//! Tauri commands for the Proxy Chain feature: named node pools and the
//! multi-hop chains built from them (see `config::builder`'s
//! `build_pool_selectors` / `build_chain_outbounds`).

use crate::domain::{ChainHop, NodePool, PoolMode, ProxyChain};
use crate::state::AppState;
use tauri::{AppHandle, State};

/// Queue one globally debounced restart — mirrors `rules.rs::apply_running`.
/// Pool/chain edits change the generated outbounds the same way rule edits
/// do, so they need the same debounced-restart contract.
fn apply_running(app: &AppHandle) {
    crate::rule_apply::request_restart(app.clone(), Vec::new());
}

#[derive(serde::Serialize)]
pub struct ListedPool {
    #[serde(flatten)]
    pool: NodePool,
    member_key: String,
}

#[tauri::command(async)]
pub fn list_pools(state: State<'_, AppState>) -> Result<Vec<ListedPool>, String> {
    state
        .with_store(|store| {
            Ok(store.pools.iter().map(|pool| ListedPool {
                pool: pool.clone(),
                member_key: store.pool_member_key(&pool.mode),
            }).collect())
        })
        .map_err(|e| e.to_string())
}

fn save_selection(store: &mut crate::storage::AppStore, mut pool: NodePool, selection: Option<crate::domain::PoolSelection>) -> NodePool {
    if let Some(mut policy) = selection {
        policy.cooldown_minutes = policy.cooldown_minutes.clamp(1, 1440);
        pool.selection = policy.automatic.then_some(policy);
        if let Some(p) = store.pools.iter_mut().find(|p| p.id == pool.id) {
            p.selection.clone_from(&pool.selection);
        }
    }
    pool
}

#[tauri::command(async)]
pub fn create_pool(
    state: State<'_, AppState>,
    name: String,
    mode: PoolMode,
    selection: Option<crate::domain::PoolSelection>,
) -> Result<NodePool, String> {
    state
        .with_store_mut(|store| {
            let pool = store.create_pool(&name, mode)?;
            Ok(save_selection(store, pool, selection))
        })
        .map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn update_pool(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    name: String,
    mode: PoolMode,
    selection: Option<crate::domain::PoolSelection>,
) -> Result<NodePool, String> {
    let pool = state
        .with_store_mut(|store| {
            let pool = store.update_pool(&id, &name, mode)?;
            Ok(save_selection(store, pool, selection))
        })
        .map_err(|e| e.to_string())?;
    // A pool's membership feeds every chain/rule that references it —
    // always worth a restart, same as editing a rule set's keyword filter.
    apply_running(&app);
    Ok(pool)
}

#[tauri::command(async)]
pub fn delete_pool(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<(), String> {
    state
        .with_store_mut(|store| store.delete_pool(&id))
        .map_err(|e| e.to_string())?;
    apply_running(&app);
    Ok(())
}

#[tauri::command(async)]
pub fn list_chains(state: State<'_, AppState>) -> Result<Vec<ProxyChain>, String> {
    state
        .with_store(|store| Ok(store.chains.clone()))
        .map_err(|e| e.to_string())
}

/// Rule-set references per chain id (set-level pin or any single rule,
/// deduped per set) — mirrors `delete_chain`'s guard so the list page can
/// show "used by N rule sets" before a delete is attempted.
#[tauri::command(async)]
pub fn list_chain_usage(
    state: State<'_, AppState>,
) -> Result<std::collections::BTreeMap<String, Vec<String>>, String> {
    state
        .with_store(|store| Ok(store.chain_rule_usage()))
        .map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn export_chain_mihomo_yaml(state: State<'_, AppState>, id: String) -> Result<String, String> {
    state.with_store(|store| {
        let chain = store.chains.iter().find(|c| c.id == id).ok_or_else(|| crate::error::AppError::NotFound(id.clone()))?;
        let nodes = chain.hops.iter().filter_map(|hop| match hop {
            ChainHop::Node { node_id } => store.find_node(node_id).cloned(),
            _ => None,
        }).collect::<Vec<_>>();
        crate::config::build_mihomo_chain_export(&nodes, chain).map(|built| built.yaml)
    }).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn use_chain(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<(bool, Vec<String>, Vec<String>), String> {
    state.use_chain(&app, &id).map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn set_chain_enabled(app: AppHandle, state: State<'_, AppState>, id: String, enabled: bool) -> Result<(), String> {
    state.toggle_chain(&id, enabled).map_err(|e| e.to_string())?;
    apply_running(&app);
    Ok(())
}

#[tauri::command(async)]
pub fn create_chain(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    hops: Vec<ChainHop>,
    name_manual: Option<bool>,
) -> Result<ProxyChain, String> {
    let created = state
        .with_store_mut(|store| {
            let chain = store.create_chain(&name, hops)?;
            store.set_chain_naming(chain, name_manual)
        })
        .map_err(|e| e.to_string())?;
    apply_running(&app);
    Ok(created)
}

#[tauri::command(async)]
pub fn update_chain(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    name: String,
    hops: Vec<ChainHop>,
    name_manual: Option<bool>,
) -> Result<ProxyChain, String> {
    let chain = state
        .with_store_mut(|store| {
            let chain = store.update_chain(&id, &name, hops)?;
            store.set_chain_naming(chain, name_manual)
        })
        .map_err(|e| e.to_string())?;
    apply_running(&app);
    Ok(chain)
}

#[tauri::command(async)]
pub fn delete_chain(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<(), String> {
    state
        .with_store_mut(|store| store.delete_chain(&id))
        .map_err(|e| e.to_string())?;
    apply_running(&app);
    Ok(())
}

/// Dashboard only needs the final prefix, without solo probes or exit lookups.
#[tauri::command(async)]
pub fn measure_chain_latency(state: State<'_, AppState>, chain_id: String) -> Result<u32, String> {
    let (tag, url) = state.with_store(|store| {
        let chain = store.chains.iter().find(|c| c.id == chain_id && c.enabled && c.hops.len() >= 2)
            .filter(|_| store.chain_in_use(&chain_id))
            .ok_or_else(|| crate::error::AppError::Config("当前代理链已切换或停用".into()))?;
        Ok((crate::config::chain_hop_outbound_tag(chain, chain.hops.len() - 1), store.settings.probe_url.clone()))
    }).map_err(|e| e.to_string())?;
    let api = state.lock_runtime().clash_api_clone().ok_or_else(|| "内核尚未就绪，请稍后重试".to_string())?;
    api.delay(&tag, &url, 6000).map_err(|e| e.to_string())
}

/// Probe every hop of one chain through the live Clash delay API — solo
/// latency per hop plus chain-prefix latency (the last hop's prefix is the
/// whole chain). Localizes which hop breaks a multi-hop chain; requires the
/// sing-box core to be running (chain-local outbound tags only exist there).
/// Also performs real-world exit verification: an ip.sb round-trip through
/// the whole chain, plus the actual exit IP via the app's loopback
/// diagnostics inbound (no user rule needed).
#[tauri::command]
pub async fn diagnose_chain(
    state: State<'_, AppState>,
    chain_id: String,
) -> Result<crate::services::chain_diag::ChainDiagnosis, String> {
    let (chain, pools, nodes, core_kind, probe_url, locale) = state
        .with_store(|store| {
            Ok((
                store.chains.iter().find(|c| c.id == chain_id).cloned(),
                store.pools.clone(),
                store.enabled_nodes(),
                crate::core::CoreKind::parse(&store.settings.core_type),
                store.settings.probe_url.clone(),
                store.settings.locale.clone(),
            ))
        })
        .map_err(|e| e.to_string())?;
    let chain = chain.ok_or_else(|| "链路不存在".to_string())?;
    if !chain.enabled { return Err("请先启用该链路".into()); }
    if core_kind != crate::core::CoreKind::SingBox {
        return Err("链路诊断仅在 sing-box 内核下可用（其余内核不支持代理链）".into());
    }
    let api = state
        .lock_runtime()
        .clash_api_clone()
        .ok_or_else(|| "内核未运行，请先启动代理后再诊断".to_string())?;
    // Belt-and-braces outer cap: the inner probes are individually bounded,
    // but this guarantees the invoke always settles even if something
    // unexpected stalls the whole future.
    match tokio::time::timeout(
        std::time::Duration::from_secs(35),
        crate::services::chain_diag::diagnose(api, chain, pools, nodes, probe_url, 6000, locale),
    )
    .await
    {
        Ok(result) => Ok(result),
        Err(_) => Err("诊断超时：部分探测长时间无响应，请检查内核与节点状态".into()),
    }
}
