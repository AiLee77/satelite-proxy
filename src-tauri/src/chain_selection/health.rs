use super::*;

/// Second probe target every candidate must pass as well as the user's URL.
pub(super) const SECOND_TARGET: &str = "https://cp.cloudflare.com/generate_204";
pub(crate) static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

#[derive(Default, Debug)]
pub(crate) struct DialFailures {
    counts: HashMap<String, u8>,
    pub pending: HashSet<String>,
}
impl DialFailures {
    pub fn record(&mut self, id: &str, failed: bool) {
        let count = self.counts.entry(id.into()).or_default();
        if !failed {
            *count = 0;
            return;
        }
        *count += 1;
        if *count >= 3 {
            *count = 0;
            self.pending.insert(id.into());
            WAKE.notify_one();
        }
    }
}

pub(super) fn epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

type Cooldowns = HashMap<String, HashMap<String, u64>>;
impl Engine {
    pub(super) fn load(state: &AppState) -> Self {
        let mut e = Self::default();
        let path = state.store_path.with_file_name("chain-cooldowns.json");
        if let Some(saved) = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Cooldowns>(&bytes).ok())
        {
            for (id, cool) in saved {
                e.history.entry(id).or_default().cool = cool;
            }
            e.prune(state);
        }
        e
    }
    pub(super) fn prune(&mut self, state: &AppState) {
        let now = epoch();
        let mut dirty = false;
        for h in self.history.values_mut() {
            let len = h.cool.len();
            h.cool.retain(|_, until| *until > now);
            dirty |= len != h.cool.len();
            h.status.excluded.insert("cooldown".into(), h.cool.len());
        }
        if dirty {
            self.persist(state);
        }
    }
    pub(super) fn persist(&self, state: &AppState) {
        let path = state.store_path.with_file_name("chain-cooldowns.json");
        let temp = path.with_extension("tmp");
        let saved: BTreeMap<_, _> = self
            .history
            .iter()
            .filter(|(_, h)| !h.cool.is_empty())
            .map(|(id, h)| (id, &h.cool))
            .collect();
        if let Err(e) = std::fs::write(&temp, serde_json::to_vec(&saved).unwrap())
            .and_then(|_| std::fs::rename(&temp, path))
        {
            crate::app_log::warn("chain", format!("保存冷却记录失败 {e}"));
        }
    }
}

/// Both targets must answer; the reported value is the first target's.
/// `on_fail(stage, class)` hears why a candidate was rejected (`first` /
/// `second` / `inactive`, and `timeout`, `http <status>` or `error`), so the
/// round log can tell a slow first target from an unreachable second one.
pub(super) fn probe_with(
    api: &ClashApi,
    tag: &str,
    url: &str,
    mut on_fail: impl FnMut(&'static str, &str),
) -> Option<u32> {
    if !api.is_active() {
        on_fail("inactive", "inactive");
        return None;
    }
    let ms = match api.delay(tag, url, 6000) {
        Ok(ms) => ms,
        Err(error) => {
            on_fail("first", &probe_error_class(&error));
            return None;
        }
    };
    if !api.is_active() {
        on_fail("inactive", "inactive");
        return None;
    }
    match api.delay(tag, SECOND_TARGET, 6000) {
        Ok(_) => Some(ms),
        Err(error) => {
            on_fail("second", &probe_error_class(&error));
            None
        }
    }
}

/// Coarse reason of a failed delay call — never the raw error text, which
/// may carry node addresses.
fn probe_error_class(error: &crate::error::AppError) -> String {
    let text = error.to_string();
    if text.contains("timeout") || text.contains("timed out") {
        return "timeout".into();
    }
    // The API client's own wording (`delay status <code>`), wherever the
    // error variant's prefix puts it; only the status number is kept.
    for marker in ["delay status ", "clash_api select status ", "clash_api status "] {
        if let Some((_, code)) = text.split_once(marker) {
            let code: String = code.trim().chars().take_while(char::is_ascii_digit).collect();
            if !code.is_empty() {
                return format!("http {code}");
            }
        }
    }
    "error".into()
}

pub(super) fn ensure_main(api: &ClashApi, group: &str, leaf: &str) -> Result<(), String> {
    let selected = || {
        api.proxy_group_now_with_timeout("proxy", Duration::from_secs(2))
            .map(|v| v.as_deref().is_some_and(|s| s == group || s == leaf))
            .map_err(|e| e.to_string())
    };
    if !selected()? {
        // A persisted selector in sing-box cache may override the generated default.
        api.select_proxy("proxy", group)
            .map_err(|e| format!("无法切到此链，请重启内核后重试：{e}"))?;
        if !selected()? {
            return Err("主选择器未确认切换，请重启内核后重试".into());
        }
    }
    Ok(())
}

pub(crate) fn activate(
    app: &AppHandle,
    api: &ClashApi,
    id: &str,
    group: &str,
) -> Result<Option<History>, String> {
    let engine = app.state::<Shared>();
    select_local(&engine, api, id, group)
}

pub(super) fn select_local(
    engine: &Shared,
    api: &ClashApi,
    id: &str,
    group: &str,
) -> Result<Option<History>, String> {
    let Some(p) = api.chain_plans.iter().find(|p| p.id == id) else {
        ensure_main(api, group, group)?;
        return Ok(None);
    };
    let mut h = engine
        .lock()
        .unwrap()
        .history
        .get(id)
        .cloned()
        .unwrap_or_default();
    let current = now(api, p)?;
    let Some(chosen) = preferred(&h, p, &current) else {
        return Err(stall_message(&h.stall(p, "cooling")));
    };
    if chosen.tag != current {
        switch(api, p, &chosen.tag)?;
    }
    ensure_main(api, group, &chosen.tag)?;
    h.status.chain_id = id.into();
    h.status.error = None;
    h.status.busy = true;
    h.show(p, chosen, None, "initial");
    Ok(Some(h))
}

pub(super) fn preferred<'a>(h: &History, p: &'a Plan, current: &str) -> Option<&'a Candidate> {
    p.find(&h.tag)
        .into_iter()
        .chain(p.find(current))
        .chain(&p.candidates)
        .find(|c| !h.cooling(p, c))
}

// Publish only after the selector and store have both committed.
pub(crate) fn publish(app: &AppHandle, api: &ClashApi, id: &str, history: Option<History>) {
    let engine = app.state::<Shared>();
    let mut e = engine.lock().unwrap();
    e.generation += 1;
    e.pending = None;
    e.verify = history.is_some();
    e.active.clear();
    e.session = Some(api.clone());
    if let Some(h) = history {
        e.active = id.into();
        e.history.insert(id.into(), h);
    }
}

pub(super) fn switch(api: &ClashApi, p: &Plan, tag: &str) -> Result<(), String> {
    api.select_proxy(&p.group, tag).map_err(|e| e.to_string())?;
    if now(api, p)? != tag {
        return Err("选择器未确认切换".into());
    }
    Ok(())
}

#[cfg(test)]
mod cooldown_tests {
    use super::*;

    #[test]
    fn probe_error_class_is_a_category_never_an_address() {
        use crate::error::AppError;
        assert_eq!(probe_error_class(&AppError::Core("timeout".into())), "timeout");
        assert_eq!(
            probe_error_class(&AppError::Core("delay status 503".into())),
            "http 503"
        );
        let other = probe_error_class(&AppError::Core("dial tcp 192.0.2.1:443: refused".into()));
        assert_eq!(other, "error");
    }

    #[test]
    fn stall_distinguishes_fresh_failures_from_waiting_out_a_cooldown() {
        let mut p = Plan {
            id: "chain".into(),
            group: "chain-h1".into(),
            candidates: vec![],
            pools: vec![(0, "p".into(), 30)],
            monitor: true,
            missing: vec![],
            excluded: Default::default(),
        };
        for (i, member) in ["a", "b", "c"].iter().enumerate() {
            p.candidates.push(Candidate {
                ids: vec![member.to_string(), "exit".into()],
                tag: format!("path-{i}"),
            });
        }
        let mut h = History::default();
        assert_eq!(h.stall(&p, "failed"), Stall { cause: "failed", cooling: 0, total: 3, retry_at: None });
        for c in p.candidates.iter().take(2) {
            h.fail(&p, c);
        }
        let stalled = h.stall(&p, "failed");
        assert_eq!((stalled.cooling, stalled.total), (2, 3));
        let retry = stalled.retry_at.expect("a cooling candidate has an end time");
        assert!(retry > epoch() && retry <= epoch() + 30 * 60);
        let fresh = stall_message(&stalled);
        assert!(fresh.starts_with(STALL_PREFIX) && fresh.contains("3 条候选") && fresh.contains("分钟后自动重试"), "{fresh}");
        let waiting = stall_message(&History::default().stall(&p, "cooling"));
        assert!(waiting.starts_with("候选冷却中") && waiting.contains("稍后自动重试"), "{waiting}");
        // Every candidate cooling: the soonest release among them.
        for c in &p.candidates.clone() {
            h.fail(&p, c);
        }
        assert_eq!(h.stall(&p, "cooling").cooling, 3);
    }

    #[test]
    fn missing_corrupt_legacy_and_expired_records() {
        let dir = std::env::temp_dir().join(format!(
            "satelite-cooldowns-{}-{}",
            std::process::id(),
            epoch()
        ));
        std::fs::create_dir(&dir).unwrap();
        let state = AppState::load(dir.clone(), None).unwrap();
        let path = state.store_path.with_file_name("chain-cooldowns.json");
        assert!(Engine::load(&state).history.is_empty());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for invalid in ["{", r#"{"node":123}"#, "[]"] {
            std::fs::write(&path, invalid).unwrap();
            assert!(Engine::load(&state).history.is_empty());
        }
        let until = epoch() + 3600;
        let data = serde_json::json!({"chain":{"expired":1,"valid":until}});
        std::fs::write(&path, data.to_string()).unwrap();
        let loaded = Engine::load(&state);
        assert_eq!(loaded.history["chain"].cool.len(), 1);
        let saved: Cooldowns = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["chain"], HashMap::from([("valid".into(), until)]));
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
