//! Bounded whole-chain selection. Tags are stable across changes in latency order.
use crate::{
    api::ClashApi,
    config::{chain_hop_outbound_tag, native_chain_node},
    domain::{ChainHop, NodePool, PoolMode, ProxyChain, ProxyNode},
    state::AppState,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, State};

pub(crate) mod health;
pub(crate) use health::DialFailures;
use health::*;
const LIMIT: usize = 10;
const PERIOD: Duration = Duration::from_secs(300);
#[derive(Clone, Debug)]
pub struct Candidate {
    pub ids: Vec<String>,
    pub tag: String,
}
impl Candidate {
    pub fn hop_tag(&self, i: usize) -> String {
        if i + 1 == self.ids.len() {
            self.tag.clone()
        } else {
            format!("{}-h{i}", self.tag)
        }
    }
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub id: String,
    pub group: String,
    pub candidates: Vec<Candidate>,
    pools: Vec<(usize, String, u16)>,
    monitor: bool,
    missing: Vec<String>,
    excluded: BTreeMap<&'static str, usize>,
}
impl Plan {
    fn keys(&self) -> HashSet<&str> {
        self.candidates.iter().map(|c| c.tag.as_str()).collect()
    }
    fn find(&self, tag: &str) -> Option<&Candidate> {
        self.candidates.iter().find(|c| c.tag == tag)
    }
}
pub fn plans(
    chains: &[ProxyChain],
    pools: &[NodePool],
    nodes: &[ProxyNode],
    owners: &HashMap<String, String>,
) -> Vec<Plan> {
    chains
        .iter()
        .filter(|c| c.enabled)
        .filter_map(|c| plan(c, pools, nodes, owners))
        .collect()
}
fn member(mode: &PoolMode, n: &ProxyNode, owners: &HashMap<String, String>) -> bool {
    match mode {
        PoolMode::Explicit { node_ids } => node_ids.contains(&n.id),
        PoolMode::Subscription { subscription_id } => owners.get(&n.id) == Some(subscription_id),
        PoolMode::Keyword { include, exclude } => {
            crate::domain::name_matches_keywords(&n.name, include, exclude)
        }
    }
}

pub fn plan(
    chain: &ProxyChain,
    pools: &[NodePool],
    nodes: &[ProxyNode],
    owners: &HashMap<String, String>,
) -> Option<Plan> {
    let last = chain.hops.len().checked_sub(1)?;
    let mut p = Plan {
        id: chain.id.clone(),
        group: chain_hop_outbound_tag(chain, last),
        candidates: vec![],
        pools: vec![],
        monitor: true,
        missing: vec![],
        excluded: BTreeMap::new(),
    };
    for (i, h) in chain.hops.iter().enumerate() {
        if let ChainHop::Pool { pool_id } = h {
            if let Some(policy) = pools
                .iter()
                .find(|pool| pool.id == *pool_id)
                .and_then(|pool| pool.selection.as_ref())
                .filter(|s| s.automatic && (i != last || s.allow_exit))
            {
                p.pools
                    .push((i, pool_id.clone(), policy.cooldown_minutes.clamp(1, 1440)));
                p.monitor &= policy.monitor;
            }
        }
    }
    if p.pools.is_empty() {
        return None;
    }
    let mut choices = vec![Vec::new(); chain.hops.len()];
    let mut fixed = HashSet::new();
    // Resolve fixed hops first. An exit without explicit consent stays pinned across candidates.
    for dynamic in [false, true] {
        for (i, h) in chain.hops.iter().enumerate() {
            if dynamic != p.pools.iter().any(|x| x.0 == i) {
                continue;
            }
            let mut list: Vec<&ProxyNode> = match h {
                ChainHop::Node { node_id } => nodes.iter().filter(|n| n.id == *node_id).collect(),
                ChainHop::Pool { pool_id } => {
                    let Some(pool) = pools.iter().find(|pool| pool.id == *pool_id) else {
                        return Some(p);
                    };
                    let mut matched: Vec<_> = nodes
                        .iter()
                        .filter(|n| member(&pool.mode, n, owners))
                        .collect();
                    if let PoolMode::Explicit { node_ids } = &pool.mode {
                        let absent = node_ids.len().saturating_sub(matched.len());
                        if absent > 0 {
                            *p.excluded.entry("deleted_or_disabled").or_default() += absent;
                        }
                        matched.sort_by_key(|n| node_ids.iter().position(|id| id == &n.id));
                    }
                    matched.retain(|n| {
                        let reason = if n.id.starts_with("chain:") {
                            Some("virtual")
                        } else if fixed.contains(&n.id) {
                            Some("loop")
                        } else if let Some(reason) = pool.excluded.get(&n.id) {
                            Some(*reason)
                        } else if matches!(n.protocol, crate::domain::Protocol::WireGuard)
                            || !native_chain_node(n)
                        {
                            Some("unsupported")
                        } else {
                            None
                        };
                        if let Some(r) = reason {
                            *p.excluded.entry(r).or_default() += 1;
                            false
                        } else {
                            true
                        }
                    });
                    if dynamic {
                        matched.sort_by_key(|n| n.latency_ms.unwrap_or(u32::MAX));
                        p.missing.extend(
                            matched
                                .iter()
                                .filter(|n| n.latency_ms.is_none())
                                .map(|n| n.id.clone()),
                        );
                    }
                    matched
                }
            };
            if list.is_empty() {
                return Some(p);
            }
            if !dynamic {
                list.truncate(1);
                if !fixed.insert(list[0].id.clone()) {
                    return Some(p);
                }
            }
            choices[i] = list;
        }
    }
    // Rotate ranked lists together. Bound the number of complete paths, even for multiple pools.
    let width = choices.iter().map(Vec::len).max().unwrap_or(0);
    for rank in 0..width {
        let mut ids = Vec::new();
        let mut used = fixed.clone();
        for (i, list) in choices.iter().enumerate() {
            if !p.pools.iter().any(|x| x.0 == i) {
                ids.push(list[0].id.clone());
                continue;
            }
            let pick = (0..list.len())
                .map(|j| list[(rank + j) % list.len()])
                .find(|n| !used.contains(&n.id));
            let Some(n) = pick else { break };
            used.insert(n.id.clone());
            ids.push(n.id.clone());
        }
        if ids.len() != choices.len() || p.candidates.iter().any(|c| c.ids == ids) {
            continue;
        }
        let hash = format!("{:x}", Sha256::digest(ids.join("|").as_bytes()));
        p.candidates.push(Candidate {
            ids,
            tag: format!("{}-opt-{}", p.group, &hash[..16]),
        });
        if p.candidates.len() == LIMIT * 2 {
            break;
        }
    }
    Some(p)
}

/// Why no candidate of the chain in use is currently usable: every
/// candidate of the last probing round failed the two-target check
/// (`failed`), or they are all waiting out a cooldown entered earlier
/// (`cooling`). `retry_at` is when the first candidate becomes probeable
/// again (unix seconds), if any is cooling.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Stall {
    pub cause: &'static str,
    pub cooling: usize,
    pub total: usize,
    pub retry_at: Option<u64>,
}

#[derive(Default, Clone, serde::Serialize)]
pub struct Status {
    chain_id: String,
    stall: Option<Stall>,
    members: Vec<(String, String)>,
    ms: Option<u32>,
    reason: String,
    busy: bool,
    excluded: BTreeMap<String, usize>,
    error: Option<String>,
}
#[derive(Default, Clone)]
pub(crate) struct History {
    verified: HashMap<String, (Instant, u32)>,
    scope: Option<(std::sync::Weak<std::sync::atomic::AtomicBool>, String)>,
    tag: String,
    baseline: Option<u32>,
    slow: u8,
    cool: HashMap<String, u64>,
    last: Option<Instant>,
    status: Status,
}
impl History {
    /// The chain's stall state, given what made candidates unusable.
    pub(super) fn stall(&self, p: &Plan, cause: &'static str) -> Stall {
        let until = |c: &Candidate| {
            p.pools
                .iter()
                .filter_map(|(i, _, _)| self.cool.get(&c.ids[*i]))
                .max()
                .copied()
        };
        let cooling: Vec<_> = p.candidates.iter().filter(|c| self.cooling(p, c)).collect();
        let retry_at = cooling.iter().filter_map(|c| until(c)).min();
        Stall {
            cause,
            cooling: cooling.len(),
            total: p.candidates.len(),
            retry_at,
        }
    }
    /// User-facing explanation of a stalled chain, for manual actions.
    pub(super) fn stall_text(&self, p: &Plan, cause: &'static str) -> String {
        stall_message(&self.stall(p, cause))
    }
    fn degraded(&mut self, ms: u32) -> bool {
        let base = *self.baseline.get_or_insert(ms);
        if ms > base.saturating_mul(2) {
            self.slow = self.slow.saturating_add(1);
        } else {
            self.slow = 0;
            self.baseline = Some(((base as u64 * 3 + ms as u64) / 4) as u32);
        }
        self.slow >= 2
    }
    fn cooling(&self, p: &Plan, c: &Candidate) -> bool {
        p.pools.iter().any(|(i, _, _)| {
            self.cool
                .get(&c.ids[*i])
                .is_some_and(|until| *until > epoch())
        })
    }
    fn fail(&mut self, p: &Plan, c: &Candidate) {
        self.verified.retain(|tag, _| {
            p.find(tag)
                .is_some_and(|other| !p.pools.iter().any(|(i, _, _)| other.ids[*i] == c.ids[*i]))
        });
        for (i, _, minutes) in &p.pools {
            self.cool
                .insert(c.ids[*i].clone(), epoch() + *minutes as u64 * 60);
        }
    }
    fn show(&mut self, p: &Plan, c: &Candidate, ms: Option<u32>, why: &str) {
        if self.tag != c.tag {
            self.baseline = ms;
            self.slow = 0;
            self.status.reason = why.into();
            self.tag = c.tag.clone();
        }
        self.status.members = p
            .pools
            .iter()
            .map(|(i, id, _)| (id.clone(), c.ids[*i].clone()))
            .collect();
        self.status.ms = ms;
    }
}
/// Why a chain in use has no usable candidate, in one sentence. `cause` is
/// `failed` right after a round in which candidates were probed and none
/// passed, `cooling` when they are merely waiting out an earlier cooldown.
pub(super) fn stall_message(stall: &Stall) -> String {
    let retry = stall.retry_at.map_or_else(
        || "稍后自动重试".to_string(),
        |at| {
            let minutes = u64::div_ceil(at.saturating_sub(epoch()), 60).max(1);
            format!("最早约 {minutes} 分钟后自动重试")
        },
    );
    if stall.cause == "failed" {
        format!(
            "{STALL_PREFIX}：本轮 {} 条候选全部失败，已进入冷却，{retry}；可点「检测」逐跳定位，或改用其他链/节点",
            stall.total
        )
    } else {
        format!("候选冷却中（{}/{}），{retry}", stall.cooling, stall.total)
    }
}

/// Every "candidates all failed" message starts with this; `run` tells stall
/// results apart from other errors by it.
const STALL_PREFIX: &str = "整链双目标检测未通过";

/// What one probing round did, for the application log (`chain_selection`).
#[derive(Default)]
struct RoundTrace {
    why: &'static str,
    candidates: usize,
    cooling: usize,
    probed: usize,
    passed: usize,
    /// (candidate tag, stage, class) of every rejected probe.
    rejected: Vec<(String, &'static str, String)>,
}

/// Hop names of a path ("a → b"), for the round log; node ids stand in for
/// names the store cannot supply.
fn path_names(state: &AppState, ids: &[String]) -> String {
    let short = |id: &str| id[id.len().saturating_sub(4)..].to_string();
    let Some(store) = state.try_lock_store() else {
        return ids.iter().map(|id| short(id)).collect::<Vec<_>>().join(" → ");
    };
    ids.iter()
        .map(|id| {
            store
                .nodes
                .iter()
                .find(|n| n.node.id == *id)
                .map(|n| n.node.name.clone())
                .unwrap_or_else(|| short(id))
        })
        .collect::<Vec<_>>()
        .join(" → ")
}

#[derive(Default)]
pub(crate) struct Engine {
    history: HashMap<String, History>,
    active: String,
    busy: bool,
    generation: u64,
    verify: bool,
    pending: Option<String>,
    session: Option<ClashApi>,
}
type Shared = Mutex<Engine>;
#[tauri::command(async)]
pub fn chain_selection_status(engine: State<'_, Shared>) -> Result<Option<Status>, String> {
    let e = engine.lock().unwrap();
    Ok(e.history.get(&e.active).map(|h| h.status.clone()))
}
#[tauri::command]
pub async fn optimize_chain(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || run(&app, Some(&id)))
        .await
        .map_err(|e| e.to_string())?
}
pub fn spawn(app: AppHandle) {
    app.manage(Mutex::new(Engine::load(&app.state::<AppState>())));
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(5)) => (),
                _ = WAKE.notified() => (),
            }
            let handle = app.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || run(&handle, None)).await;
        }
    });
}
fn valid(state: &AppState, api: &ClashApi, id: &str) -> bool {
    api.is_active() && state.try_lock_store().is_some_and(|s| s.chain_in_use(id))
}
fn now(api: &ClashApi, p: &Plan) -> Result<String, String> {
    api.proxy_group_now_with_timeout(&p.group, Duration::from_secs(2))
        .map_err(|e| e.to_string())?
        .filter(|tag| p.find(tag).is_some())
        .ok_or_else(|| "代理链选择器尚未就绪".to_string())
}
fn run(app: &AppHandle, manual: Option<&str>) -> Result<(), String> {
    let state = app.state::<AppState>();
    let engine = app.state::<Shared>();
    if state.is_core_transitioning() {
        return Err("内核正在切换".into());
    }
    engine.lock().unwrap().prune(&state);
    let Some(api) = state.try_clash_api_clone() else {
        if engine
            .lock()
            .unwrap()
            .session
            .as_ref()
            .is_some_and(|old| !old.is_active())
        {
            engine.lock().unwrap().active.clear();
        }
        return Err("请先在首页启动 sing-box，待内核就绪后再重新选优".into());
    };
    let (id, url) = {
        let store = state.try_lock_store().ok_or("配置忙，请稍后重试")?;
        let id = store
            .settings
            .current_node_id
            .as_deref()
            .and_then(|s| s.strip_prefix("chain:"))
            .unwrap_or_default();
        if manual.is_some_and(|m| m != id) {
            return Err("请先点击该链的「使用此链」，通过检测后再重新选优".into());
        }
        if !store.chain_in_use(id) || !api.chain_plans.iter().any(|p| p.id == id) {
            engine.lock().unwrap().active.clear();
            return Err("当前会话缺少该链的自动选优配置，请检查池设置并重启内核".into());
        }
        (
            id.to_owned(),
            if store.settings.probe_url.trim().is_empty() {
                "https://www.gstatic.com/generate_204".into()
            } else {
                store.settings.probe_url.clone()
            },
        )
    };
    let p = api.chain_plans.iter().find(|p| p.id == id).unwrap();
    let (mut h, force, initial, urgent, verify, generation) = {
        let mut e = engine.lock().unwrap();
        if e.busy {
            return Err("正在选优".into());
        }
        let initial =
            e.active != id || !e.session.as_ref().is_some_and(|old| old.same_session(&api));
        let force = manual.is_some() || initial && e.pending.as_ref() == Some(&id);
        if state.is_core_transitioning() || !valid(&state, &api, &id) {
            return Err("链已切换".into());
        }
        let verify = e.verify && !initial;
        let mut h = e.history.get(&id).cloned().unwrap_or_default();
        if !h
            .scope
            .as_ref()
            .is_some_and(|(old, target)| old.ptr_eq(&api.session_token()) && target == &url)
        {
            h.verified.clear();
            h.scope = Some((api.session_token(), url.clone()));
        }
        let urgent = api.chain_failures.lock().unwrap().pending.remove(&id);
        if !verify
            && !urgent
            && !force
            && !initial
            && (!p.monitor || h.last.is_some_and(|at| at.elapsed() < PERIOD))
        {
            return Ok(());
        }
        if initial {
            e.pending = None;
        }
        e.active = id.clone();
        e.session = Some(api.clone());
        e.busy = true;
        h.status.chain_id = id.clone();
        h.status.busy = true;
        h.status.error = None;
        h.last = Some(Instant::now());
        e.history.insert(id.clone(), h.clone());
        e.verify = false;
        (h, force, initial, urgent, verify, e.generation)
    };
    let old_tag = h.tag.clone();
    let was_stalled = h.status.stall.is_some();
    let trace = std::sync::Mutex::new(RoundTrace::default());
    let result = round(
        &state, &api, p, &url, &mut h, force, initial, urgent, verify, &engine, generation,
        &trace,
    );
    let mut e = engine.lock().unwrap();
    e.busy = false;
    if generation != e.generation {
        WAKE.notify_one();
        return Err("链已切换".into());
    }
    let stalled = matches!(&result, Err(err) if err.starts_with(STALL_PREFIX));
    if verify && result.is_err() && !stalled {
        e.verify = true;
    }
    h.status.busy = false;
    // Recomputed after every round from the cooldown table, so it clears by
    // itself once the first cooldown expires or a candidate passes.
    h.status.stall = stalled.then(|| {
        let cause = if trace.lock().unwrap().rejected.is_empty() { "cooling" } else { "failed" };
        h.stall(p, cause)
    });
    if let Err(err) = &result {
        h.status.error = Some(err.clone());
    }
    drop(e);
    let trace = trace.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner());
    log_round(&state, p, &h, &trace, &result, was_stalled);
    let mut e = engine.lock().unwrap();
    let restart = matches!(result, Ok(true));
    if restart {
        e.pending = Some(id.clone());
    }
    if valid(&state, &api, &id) {
        if matches!(&result, Err(err) if err.starts_with(STALL_PREFIX)) {
            // One notification per stall: entering the state is news, the
            // rounds that merely confirm it are not.
            if !was_stalled {
                let _ = app.emit("chain-failover", false);
            }
        } else if matches!(result, Ok(false))
            && old_tag != h.tag
            && h.status.reason == "failed"
            && h.status.ms.is_some()
        {
            let _ = app.emit("chain-failover", true);
        }
    }
    if result.is_err() && initial && h.status.members.is_empty() {
        e.active.clear();
    }
    e.history.insert(id, h);
    e.persist(&state);
    drop(e);
    if restart {
        crate::rule_apply::request_restart(app.clone(), vec![]);
    }
    result.map(|_| ())
}

/// One line per round that probed (idle rounds stay silent) with what an
/// exhaustion report needs: how many candidates existed and how many were
/// already cooling, which target rejected each candidate (`first`/`second`
/// and `timeout` / `http <status>` / `error`), what was picked, and — on
/// exhaustion — the hop(s) every rejected candidate shares (a failing shared
/// exit cools a healthy relay pool too; then the exit is the part to blame).
fn log_round(
    state: &AppState,
    p: &Plan,
    h: &History,
    trace: &RoundTrace,
    result: &Result<bool, String>,
    was_stalled: bool,
) {
    let outcome = match result {
        Err(err) if err.starts_with(STALL_PREFIX) => "exhausted",
        Err(_) => "error",
        Ok(true) => "rebuild_requested",
        Ok(false) if trace.probed == 0 => return,
        Ok(_) => "kept_or_switched",
    };
    if outcome == "exhausted" && was_stalled && trace.probed == 0 {
        return; // a round that only re-confirms an unchanged stall probes nothing
    }
    let short = |tag: &str| tag[tag.len().saturating_sub(6)..].to_string();
    let mut line = format!(
        "chain={} why={} candidates={} cooling={} probed={} passed={} outcome={} ms={} cooldowns={} retry_in_s={}",
        &p.id[p.id.len().saturating_sub(8)..],
        trace.why,
        trace.candidates,
        trace.cooling,
        trace.probed,
        trace.passed,
        outcome,
        h.status.ms.map_or("-".into(), |ms| ms.to_string()),
        h.cool.len(),
        h.status
            .stall
            .as_ref()
            .and_then(|s| s.retry_at)
            .map_or("-".into(), |at| at.saturating_sub(epoch()).to_string()),
    );
    if p.find(&h.tag).is_some() {
        line.push_str(&format!(" current={}", short(&h.tag)));
    }
    if !trace.rejected.is_empty() {
        let rejected: Vec<String> = trace
            .rejected
            .iter()
            .filter_map(|(tag, stage, class)| {
                Some(format!(
                    "{}[{}]:{stage}/{class}",
                    short(tag),
                    path_names(state, &p.find(tag)?.ids)
                ))
            })
            .collect();
        line.push_str(&format!(" rejected=[{}]", rejected.join(", ")));
        if outcome == "exhausted" {
            // Hops shared by every rejected candidate: the part of the path
            // that alone can explain all of them failing at once.
            let failed: Vec<_> = trace.rejected.iter().filter_map(|(tag, _, _)| p.find(tag)).collect();
            if let Some(first) = failed.first() {
                let shared: Vec<String> = first
                    .ids
                    .iter()
                    .filter(|id| failed.iter().all(|c| c.ids.contains(id)))
                    .cloned()
                    .collect();
                if !shared.is_empty() {
                    line.push_str(&format!(" shared_failed_hops=[{}]", path_names(state, &shared)));
                }
            }
        }
    }
    if let Err(err) = result {
        if !err.starts_with(STALL_PREFIX) {
            line.push_str(&format!(" error={err}"));
        }
    }
    crate::app_log::info("chain_selection", line);
}

// The round's inputs mirror the engine state one by one; grouping them
// into a struct would only move the same fields elsewhere.
#[allow(clippy::too_many_arguments)]
fn round(
    state: &AppState,
    api: &ClashApi,
    p: &Plan,
    url: &str,
    h: &mut History,
    force: bool,
    initial: bool,
    urgent: bool,
    verify: bool,
    engine: &Shared,
    generation: u64,
    trace: &std::sync::Mutex<RoundTrace>,
) -> Result<bool, String> {
    let fresh_task = || engine.lock().unwrap().generation == generation && api.is_active();
    let tag = now(api, p)?;
    let current = p.find(&tag).unwrap();
    h.show(
        p,
        current,
        if initial { None } else { h.status.ms },
        "initial",
    );
    h.status.excluded = p
        .excluded
        .iter()
        .map(|(k, n)| (k.to_string(), *n))
        .collect();
    if !verify && !force && !urgent && !p.monitor {
        return Ok(false);
    }
    {
        let _guard = state.begin_core_transition().map_err(|e| e.to_string())?;
        if !fresh_task() || !valid(state, api, &p.id) {
            return Err("链已切换".into());
        }
        ensure_main(api, &p.group, &tag)?;
    }
    let missing = if urgent || verify {
        vec![]
    } else {
        let s = state.try_lock_store().ok_or("配置忙")?;
        let missing: HashSet<_> = p.missing.iter().collect();
        s.enabled_nodes()
            .into_iter()
            .filter(|n| {
                missing.contains(&n.id)
                    && n.latency_ms.is_none()
                    && !h.cool.get(&n.id).is_some_and(|until| *until > epoch())
                    && !s.nodes.iter().any(|stored| {
                        stored.node.id == n.id && stored.latency_error.as_deref() == Some("timeout")
                    })
            })
            .collect::<Vec<_>>()
    };
    if !missing.is_empty() {
        let results = tauri::async_runtime::block_on(crate::services::latency::probe_nodes(
            &missing,
            Some(6000),
            Some(8),
            Some(api.clone()),
            url.into(),
        ))
        .map_err(|e| e.to_string())?;
        if !valid(state, api, &p.id) {
            return Err("链已切换".into());
        }
        let changes = state.try_apply_latency_results(&results).ok_or("配置忙")?;
        crate::state::emit_node_latency_changes(&changes);
    }
    let fresh = if urgent || verify {
        p.clone()
    } else {
        let s = state.try_lock_store().ok_or("配置忙")?;
        let c = s.chains.iter().find(|c| c.id == p.id).ok_or("链已删除")?;
        plan(
            c,
            &s.config_pools(),
            &s.enabled_nodes(),
            &s.enabled_node_subscriptions(),
        )
        .ok_or("选优已关闭")?
    };
    h.status.excluded = fresh
        .excluded
        .iter()
        .map(|(k, n)| (k.to_string(), *n))
        .collect();
    {
        let mut t = trace.lock().unwrap();
        t.candidates = fresh.candidates.len();
        t.cooling = fresh.candidates.iter().filter(|c| h.cooling(&fresh, c)).count();
    }
    if fresh.candidates.is_empty() {
        // No path at all: say which filter removed the members.
        let excluded: Vec<String> = fresh
            .excluded
            .iter()
            .map(|(k, n)| format!("{k}:{n}"))
            .collect();
        crate::app_log::info(
            "chain_selection",
            format!(
                "chain={} why={} candidates=0 outcome=no_candidates excluded=[{}] monitor={}",
                &p.id[p.id.len().saturating_sub(8)..],
                "pending",
                excluded.join(", "),
                fresh.monitor
            ),
        );
        return Err("没有合格的整链候选".into());
    }
    if !valid(state, api, &p.id) {
        return Err("链已切换".into());
    }
    if !fresh_task() {
        return Err("链已切换".into());
    }
    if !urgent && fresh.keys() != p.keys() {
        return Ok(true);
    }
    let why = if force {
        "manual"
    } else if urgent {
        "monitor"
    } else if verify {
        "use"
    } else if initial {
        "initial"
    } else {
        "monitor"
    };
    let ranked = if urgent { p } else { &fresh };
    trace.lock().unwrap().why = why;
    let mut selected = tag.clone();
    loop {
        let (winner, reason) = choose(h, ranked, &tag, why, |c| {
            if !fresh_task() || state.is_core_transitioning() {
                return Err("链已切换".into());
            }
            {
                let mut t = trace.lock().unwrap();
                t.probed += 1;
            }
            let result = probe_with(api, &c.tag, url, |stage, class| {
                trace.lock().unwrap().rejected.push((c.tag.clone(), stage, class.to_string()));
            });
            if result.is_some() {
                trace.lock().unwrap().passed += 1;
            }
            if !fresh_task() {
                return Err("链已切换".into());
            }
            Ok(result)
        })?;
        h.status.excluded.insert("cooldown".into(), h.cool.len());
        if !valid(state, api, &p.id) {
            return Err("链已切换".into());
        }
        let Some((candidate, mut ms)) = winner else {
            h.status.ms = None;
            let cause = if trace.lock().unwrap().rejected.is_empty() { "cooling" } else { "failed" };
            return Err(h.stall_text(ranked, cause));
        };
        if candidate.tag != selected {
            let _guard = state.begin_core_transition().map_err(|e| e.to_string())?;
            if !fresh_task()
                || !valid(state, api, &p.id)
                || !state
                    .try_lock_runtime()
                    .and_then(|r| r.clash_api_clone())
                    .is_some_and(|a| a.same_session(api))
                || now(api, p)? != selected
            {
                return Err("代理链已变化，放弃过期结果".into());
            }
            switch(api, p, &candidate.tag)?;
            selected.clone_from(&candidate.tag);
            drop(_guard);
            if reason == "failed" {
                trace.lock().unwrap().probed += 1;
                let check = probe_with(api, &candidate.tag, url, |stage, class| {
                    trace.lock().unwrap().rejected.push((candidate.tag.clone(), stage, class.to_string()));
                });
                if check.is_some() {
                    trace.lock().unwrap().passed += 1;
                }
                if !fresh_task() {
                    return Err("链已切换".into());
                }
                let Some(verified) = check else {
                    h.fail(p, candidate);
                    h.show(p, candidate, None, reason);
                    continue;
                };
                h.verified
                    .insert(candidate.tag.clone(), (Instant::now(), verified));
                ms = verified;
            }
        }
        h.show(p, candidate, Some(ms), reason);
        return Ok(false);
    }
}
fn choose<'a>(
    h: &mut History,
    p: &'a Plan,
    tag: &str,
    mut why: &'static str,
    probe: impl Fn(&Candidate) -> Result<Option<u32>, String> + Sync,
) -> Result<(Option<(&'a Candidate, u32)>, &'static str), String> {
    let mut best = None;
    h.verified
        .retain(|_, (at, _)| at.elapsed() < Duration::from_secs(600));
    if why == "manual" {
        h.verified.clear();
    }
    if matches!(why, "monitor" | "use") {
        let current = p.find(tag).ok_or("当前成员已失效")?;
        if !h.cooling(p, current) {
            let cached = if why == "use" {
                h.verified.get(tag).map(|v| v.1)
            } else {
                None
            };
            if let Some(ms) = cached {
                return Ok((Some((current, ms)), why));
            }
            if let Some(ms) = probe(current)? {
                h.verified.insert(tag.into(), (Instant::now(), ms));
                best = Some((current, ms));
                if why == "use" || !h.degraded(ms) {
                    return Ok((best, why));
                }
                why = "slow";
            } else {
                h.fail(p, current);
                why = "failed";
            }
        } else {
            why = "failed";
        }
    }
    // Join in rank order. Merge all failures before choosing, including shared pool members.
    for batch in p.candidates.chunks(LIMIT) {
        for wave in batch.chunks(5) {
            let results = std::thread::scope(|scope| {
                let jobs: Vec<_> = wave
                    .iter()
                    .filter(|c| !h.cooling(p, c) && !(why == "slow" && c.tag == tag))
                    .map(|c| {
                        let cached = h.verified.get(&c.tag).map(|v| v.1);
                        let probe = &probe;
                        (
                            c,
                            cached,
                            cached.is_none().then(|| scope.spawn(move || probe(c))),
                        )
                    })
                    .collect();
                jobs.into_iter()
                    .map(|(c, cached, job)| {
                        let ms = match job {
                            Some(job) => job.join().map_err(|_| "候选检测异常")??,
                            None => cached,
                        };
                        Ok((c, ms, cached.is_none()))
                    })
                    .collect::<Result<Vec<_>, String>>()
            })?;
            for &(c, ms, _) in &results {
                if ms.is_none() {
                    h.fail(p, c);
                }
            }
            best = best.filter(|(c, _)| !h.cooling(p, c));
            for (c, ms, measured) in results {
                let Some(ms) = ms else { continue };
                if h.cooling(p, c) {
                    continue;
                }
                if measured {
                    h.verified.insert(c.tag.clone(), (Instant::now(), ms));
                }
                if best.is_none_or(|(_, old)| why != "failed" && ms < old) {
                    best = Some((c, ms));
                }
            }
            if why == "failed" && best.is_some() {
                break;
            }
        }
        if best.is_some() {
            break;
        }
    }
    Ok((best, why))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mock() -> Plan {
        Plan {
            id: "mock".into(),
            group: "chain-h1".into(),
            monitor: true,
            missing: vec![],
            excluded: Default::default(),
            pools: vec![(0, "p".into(), 30)],
            candidates: ["a", "b", "c"]
                .map(|id| Candidate {
                    ids: vec![id.into(), "exit".into()],
                    tag: format!("path-{id}"),
                })
                .to_vec(),
        }
    }
    #[test]
    fn timing_mock() {
        let mut p = mock();
        p.candidates = (0..10)
            .map(|i| Candidate {
                ids: vec![i.to_string(), "exit".into()],
                tag: i.to_string(),
            })
            .collect();
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let calls = AtomicUsize::new(0);
        let delay = |_: &Candidate| -> Result<Option<u32>, String> {
            peak.fetch_max(active.fetch_add(1, SeqCst) + 1, SeqCst);
            calls.fetch_add(1, SeqCst);
            for _ in 0..2 {
                std::thread::sleep(Duration::from_millis(40));
            }
            active.fetch_sub(1, SeqCst);
            Ok(Some(40))
        };
        let mut h = History::default();
        h.tag = "3".into();
        for (mode, expected) in [("use", 1), ("use", 0), ("manual", 10)] {
            let start = Instant::now();
            let c = preferred(&h, &p, "0").unwrap();
            assert_eq!(c.tag, "3");
            let pick = start.elapsed();
            let start = Instant::now();
            let _ = choose(&mut h, &p, &c.tag, mode, delay).unwrap();
            println!("{mode} pick {pick:?} verify {:?}", start.elapsed());
            assert_eq!(calls.swap(0, SeqCst), expected);
        }
        assert_eq!(peak.into_inner(), 5);
        h.verified.get_mut("3").unwrap().0 -= Duration::from_secs(601);
        let (winner, reason) = choose(&mut h, &p, "3", "use", |c| {
            assert_eq!(c.tag, "3");
            Ok(None)
        })
        .unwrap();
        assert_eq!(reason, "failed");
        assert_eq!(winner.unwrap().0.tag, "0");
        assert_eq!(preferred(&h, &p, "3").unwrap().tag, "0");
    }

    #[test]
    fn whole_chain_beats_first_rank_and_failure_cools() {
        let p = mock();
        let mut h = History::default();
        let calls = Mutex::new(vec![]);
        let (best, _) = choose(&mut h, &p, "path-a", "initial", |c| {
            calls.lock().unwrap().push(c.tag.clone());
            Ok(match c.tag.as_str() {
                "path-a" => Some(400),
                "path-b" => Some(80),
                _ => None,
            })
        })
        .unwrap();
        let mut calls = calls.into_inner().unwrap();
        calls.sort();
        assert_eq!(calls, ["path-a", "path-b", "path-c"]);
        assert_eq!(best.unwrap().0.tag, "path-b");
        let (next, reason) = choose(&mut h, &p, "path-b", "monitor", |c| {
            assert_ne!(c.tag, "path-c");
            Ok((c.tag == "path-a").then_some(210))
        })
        .unwrap();
        assert_eq!(reason, "failed");
        assert_eq!(next.unwrap().0.tag, "path-a");
        assert_eq!(h.cool.len(), 2);
        assert!(h.cool["b"] > epoch() + 1790);
        h.cool.insert("b".into(), epoch());
        assert!(!h.cooling(&p, &p.candidates[1]));
    }
    #[test]
    fn normal_or_one_slow_sample_never_scans() {
        let p = mock();
        let mut h = History::default();
        h.show(&p, &p.candidates[0], Some(100), "initial");
        for ms in [100, 201, 100, 250] {
            let (v, _) = choose(&mut h, &p, "path-a", "monitor", |c| {
                assert_eq!(c.tag, "path-a");
                Ok(Some(ms))
            })
            .unwrap();
            assert_eq!(v.unwrap().0.tag, "path-a");
        }
        let (v, why) = choose(&mut h, &p, "path-a", "monitor", |c| {
            Ok(Some(if c.tag == "path-a" { 300 } else { 120 }))
        })
        .unwrap();
        assert_eq!(why, "slow");
        assert_eq!(v.unwrap().0.tag, "path-b");
    }
    #[test]
    fn all_cooled_do_not_retry() {
        let p = mock();
        let mut h = History::default();
        for c in &p.candidates {
            h.fail(&p, c);
        }
        assert!(choose(&mut h, &p, "path-a", "manual", |_| panic!())
            .unwrap()
            .0
            .is_none());
    }
    fn read_mock_request(socket: &std::net::TcpStream) -> String {
        use std::io::{BufRead, BufReader, Read};
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut reader = BufReader::new(socket);
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        let mut len = 0;
        for header in reader.by_ref().lines() {
            let header = header.unwrap();
            if header.is_empty() {
                break;
            }
            if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                len = value.trim().parse::<usize>().unwrap();
            }
        }
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        if request.starts_with("PUT ") {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).unwrap()["name"],
                "chain-h1"
            );
        }
        request
    }

    #[test]
    fn foreground_uses_only_local_selectors() {
        use std::io::Write;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut api = ClashApi::new("127.0.0.1", server.local_addr().unwrap().port(), "mock");
        api.chain_plans = std::sync::Arc::new(vec![mock()]);
        let fake = std::thread::spawn(move || {
            for (group, value) in [
                ("proxy", "fixed"),
                ("chain-h1", "path-a"),
                ("proxy", "chain-h1"),
            ] {
                let (mut socket, _) = server.accept().unwrap();
                let request = read_mock_request(&socket);
                assert!(request.starts_with(&format!("GET /proxies/{group} ")));
                let body = serde_json::json!({"now":value}).to_string();
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        let engine = Shared::default();
        let start = Instant::now();
        assert!(select_local(&engine, &api, "fixed", "fixed")
            .unwrap()
            .is_none());
        println!("fixed local {:?}", start.elapsed());
        let start = Instant::now();
        let h = select_local(&engine, &api, "mock", "chain-h1")
            .unwrap()
            .unwrap();
        println!("automatic local {:?}", start.elapsed());
        assert!(h.status.busy);
        assert_eq!(h.tag, "path-a");
        fake.join().unwrap();
    }

    #[test]
    fn active_selector_accepts_leaf_and_repairs_cached_node() {
        use std::io::Write;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = ClashApi::new("127.0.0.1", server.local_addr().unwrap().port(), "mock");
        let fake = std::thread::spawn(move || {
            for (verb, value) in [
                ("GET", "path-a"),
                ("GET", "node-old"),
                ("PUT", ""),
                ("GET", "chain-h1"),
            ] {
                let (mut socket, _) = server.accept().unwrap();
                let request = read_mock_request(&socket);
                assert!(request.starts_with(&format!("{verb} /proxies/proxy ")));
                let body = serde_json::json!({"now":value}).to_string();
                write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
            }
        });
        ensure_main(&api, "chain-h1", "path-a").unwrap();
        ensure_main(&api, "chain-h1", "path-a").unwrap();
        fake.join().unwrap();
    }

    #[test]
    fn use_checks_both_targets_and_falls_through() {
        use std::io::Write;
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = ClashApi::new("127.0.0.1", server.local_addr().unwrap().port(), "mock");
        let fake = std::thread::spawn(move || {
            let mut expected = vec![
                ("path-a", "primary.invalid", Some(10)),
                ("path-a", "cp.cloudflare.com", None),
                ("path-b", "primary.invalid", None),
                ("path-c", "primary.invalid", Some(123)),
                ("path-c", "cp.cloudflare.com", Some(9)),
            ];
            while !expected.is_empty() {
                let (mut socket, _) = server.accept().unwrap();
                let request = read_mock_request(&socket);
                let index = expected
                    .iter()
                    .position(|&(path, target, _)| {
                        request.contains(path) && request.contains(target)
                    })
                    .expect("unexpected request");
                let (_, _, delay) = expected.remove(index);
                let status = if delay.is_some() {
                    "200 OK"
                } else {
                    "504 Timeout"
                };
                let body = serde_json::json!({"delay":delay}).to_string();
                write!(socket,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let p = mock();
        let mut h = History::default();
        let (winner, why) = choose(&mut h, &p, "path-a", "use", |c| {
            Ok(probe_with(&api, &c.tag, "https://primary.invalid/generate_204", |_, _| {}))
        })
        .unwrap();
        assert_eq!(
            winner.map(|(c, ms)| (c.tag.as_str(), ms)),
            Some(("path-c", 123))
        );
        assert_eq!(why, "failed");
        assert!(h.cool.contains_key("a") && h.cool.contains_key("b"));
        fake.join().unwrap();
    }

    #[test]
    fn second_ten_only_when_first_ten_fail_or_cool() {
        let mut p = mock();
        p.candidates = (1..=20)
            .map(|rank| Candidate {
                ids: vec![rank.to_string(), "exit".into()],
                tag: rank.to_string(),
            })
            .collect();
        let mut h = History::default();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let (winner, _) = choose(&mut h, &p, "1", "manual", |c| {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok((c.tag == "20").then_some(77))
        })
        .unwrap();
        assert_eq!(winner.unwrap().0.tag, "20");
        assert_eq!(calls.into_inner(), 20);
        let (winner, _) = choose(&mut h, &p, "1", "use", |_| panic!("cached replacement")).unwrap();
        assert_eq!(winner.unwrap().0.tag, "20");
        let mut healthy = History::default();
        choose(&mut healthy, &p, "1", "manual", |c| {
            assert!(c.tag.parse::<usize>().unwrap() <= 10);
            Ok(Some(10))
        })
        .unwrap();
    }

    #[test]
    fn three_consecutive_failures_wake_only_the_affected_chain() {
        let mut f = DialFailures::default();
        for failure in [true, true, false, true, true] {
            f.record("a", failure);
        }
        f.record("b", true);
        assert!(f.pending.is_empty());
        f.record("a", true);
        assert!(f.pending.remove("a"));
        assert!(f.pending.is_empty());
    }

    #[test]
    fn exit_auto_requires_consent() {
        use crate::domain::PoolSelection;
        let mut pool = NodePool::new(
            "test",
            PoolMode::Subscription {
                subscription_id: "s".into(),
            },
        );
        pool.selection = Some(PoolSelection {
            automatic: true,
            ..Default::default()
        });
        let c = ProxyChain::new(
            "x",
            vec![
                ChainHop::Node {
                    node_id: "a".into(),
                },
                ChainHop::Pool {
                    pool_id: pool.id.clone(),
                },
            ],
        );
        assert!(plan(&c, &[pool.clone()], &[], &HashMap::new()).is_none());
        pool.selection.as_mut().unwrap().allow_exit = true;
        assert!(plan(&c, &[pool], &[], &HashMap::new()).is_some());
    }
}
