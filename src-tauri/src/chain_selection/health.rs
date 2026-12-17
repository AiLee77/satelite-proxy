use super::*;

pub(super) const EXHAUSTED: &str = "整链双目标检测失败，候选已耗尽或冷却中，请更换节点或稍后重试";
pub(super) static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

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

pub(super) fn probe(api: &ClashApi, tag: &str, url: &str) -> Option<u32> {
    let ms = api.delay(tag, url, 6000).ok()?;
    if !api.is_active() {
        return None;
    }
    api.delay(tag, "https://cp.cloudflare.com/generate_204", 6000)
        .ok()?;
    Some(ms)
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

pub(crate) fn gate(
    app: &AppHandle,
    state: &AppState,
    api: &ClashApi,
    id: &str,
    group: &str,
    url: &str,
) -> Result<(), String> {
    let url = if url.trim().is_empty() {
        "https://www.gstatic.com/generate_204"
    } else {
        url.trim()
    };
    let Some(p) = api.chain_plans.iter().find(|p| p.id == id) else {
        probe(api, group, url).ok_or("整链双目标检测失败，请检查跳点或更换节点")?;
        return ensure_main(api, group, group);
    };
    let engine = app.state::<Shared>();
    let mut h = {
        let mut e = engine.lock().unwrap();
        if e.busy {
            return Err("正在选优，请稍后再使用此链".into());
        }
        e.busy = true;
        e.history.get(id).cloned().unwrap_or_default()
    };
    h.status.chain_id = id.into();
    h.status.error = None;
    let result = (|| {
        let current = now(api, p)?;
        let mut selected = current.clone();
        loop {
            let (winner, reason) =
                choose(&mut h, p, &current, "use", |c| Ok(probe(api, &c.tag, url)))?;
            let (c, mut ms) = winner.ok_or(EXHAUSTED)?;
            if c.tag != selected {
                switch(api, p, &c.tag)?;
                selected.clone_from(&c.tag);
                let Some(verified) = probe(api, &c.tag, url) else {
                    h.fail(p, c);
                    continue;
                };
                ms = verified;
            }
            ensure_main(api, group, &c.tag)?;
            h.show(
                p,
                c,
                Some(ms),
                if reason == "use" { "initial" } else { reason },
            );
            return Ok::<_, String>(());
        }
    })();
    let mut e = engine.lock().unwrap();
    e.busy = false;
    if result.is_ok() {
        e.active = id.into();
        e.session = Some(api.clone());
        h.last = Some(Instant::now());
    }
    h.status.excluded.insert("cooldown".into(), h.cool.len());
    e.history.insert(id.into(), h);
    e.persist(state);
    result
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
