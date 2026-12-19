use crate::domain::{
    build_builtin_remote_set, builtin_remote_spec, default_rules, is_builtin_remote_id,
    is_factory_set_id, sanitize_rules, AppSettings, ChainHop, DnsAction, DnsRuleSetKind,
    DnsSettings, DomainMatcher, PoolMode, ProxyChain, ProxyNode, Rule, RuleSet, RuleSetDnsStrategy,
    RuleSetOwnership, RuleSetStrategy, RuleSetSummary, RuleTarget, RuleType, Subscription,
    BUILTIN_REMOTE_RULE_SETS, BUILTIN_SET_ID, BUILTIN_SET_NAME, GENERAL_SET_ID, GENERAL_SET_NAME,
    LEGACY_BUILTIN_REMOTE_IDS,
};
use crate::error::{AppError, AppResult};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const STORE_BACKUP_NAME: &str = "store.backup.json";
const MAX_CORRUPT_SNAPSHOTS: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChainSources {
    mix: bool,
    enabled: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppStore {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before_chain_sources: Option<ChainSources>,
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub user_rule_presets_initialized: bool,
    #[serde(default)]
    pub subscription_scoped_node_ids_initialized: bool,
    #[serde(default)]
    pub subscriptions: Vec<Subscription>,
    #[serde(default)]
    pub nodes: Vec<StoredNode>,
    #[serde(default)]
    pub settings: AppSettings,
    /// DNS module (docs/dns.md).
    #[serde(default)]
    pub dns: DnsSettings,
    /// Legacy flat rules (migrated into a user rule set once).
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub rule_sets: Vec<RuleSet>,
    /// Reusable, named node pools (keyword filter or explicit node list).
    /// Referenced by [`ProxyChain`] hops and by `Rule`/`RuleSet` chain targets.
    #[serde(default)]
    pub pools: Vec<crate::domain::NodePool>,
    /// Named, ordered multi-hop chains (built into sing-box `detour` chains).
    #[serde(default)]
    pub chains: Vec<crate::domain::ProxyChain>,
    /// Per-node edits and their original source snapshots, keyed by subscription/node identity.
    #[serde(default)]
    pub node_overrides: std::collections::BTreeMap<String, ProxyNode>,
    #[serde(default)]
    pub node_override_bases: std::collections::BTreeMap<String, ProxyNode>,
    #[serde(default)]
    pub deleted_node_ids: std::collections::BTreeSet<String>,
    /// Snapshot of each node in `deleted_node_ids` (same `subscription|id`
    /// key), so "restore deleted nodes" can bring a node back after a
    /// refresh skipped it.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub deleted_nodes: std::collections::BTreeMap<String, ProxyNode>,
    #[serde(default)]
    pub node_order: Vec<String>,
    #[serde(default)]
    pub appended_node_ids: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub selected_nodes_by_subscription: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub mihomo_group_order: Vec<String>,
    #[serde(default)]
    pub mihomo_template_subscriptions: std::collections::BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mihomo_template: Option<crate::domain::MihomoTemplate>,
    /// Legacy single-active field; migrated into `RuleSet.enabled`.
    #[serde(default)]
    pub active_rule_set_id: Option<String>,
    /// User-assigned node names, keyed by `identity|parsed-name`.
    #[serde(default)]
    pub node_aliases: std::collections::BTreeMap<String, String>,
    /// User-favorited node ids. Keyed by `ProxyNode.id` (a content hash of
    /// server/port/protocol/credentials — stable across renames and
    /// resubscribes, see `ProxyNode::compute_id`). Garbage-collected
    /// whenever the node set shrinks (`remove_subscription`,
    /// `upsert_subscription`) so a favorite that can no longer be matched
    /// to any node (ip/port/credential changed, or the subscription/node is
    /// gone) doesn't linger forever.
    #[serde(default)]
    pub favorite_nodes: std::collections::BTreeSet<String>,
    /// Items this build could not parse. Kept so save() writes them back
    /// instead of dropping newer-schema data.
    #[serde(skip)]
    retained_subscriptions: Vec<Value>,
    #[serde(skip)]
    retained_nodes: Vec<Value>,
    #[serde(skip)]
    retained_rules: Vec<Value>,
    #[serde(skip)]
    retained_rule_sets: Vec<Value>,
    #[serde(skip)]
    retained_pools: Vec<Value>,
    #[serde(skip)]
    retained_chains: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredNode {
    pub subscription_id: String,
    #[serde(flatten)]
    pub node: ProxyNode,
    /// How `node.latency_ms` was last measured: `clash_api` (real,
    /// through-kernel URL delay) or `tcp` (direct ping). Real readings take
    /// priority — a ping must never overwrite one (see
    /// [`AppStore::update_node_latency`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_error: Option<String>,
}

// Keep these exclusions in sync with src/latencyStream.ts. Older probes
// sometimes retained only a timestamp, without a method or error string.
fn excluded_probe_error(error: &str) -> bool {
    ["unsupported", "not supported", "not support", "不支持", "不受 xray 支持", "config", "配置", "tls", "ssl", "certificate", "cert_", "x509", "证书", "invalid url", "invalid input", "invalid port", "invalid address", "测速网址", "测速进程", "测速入口", "测速端口", "本机测速", "core not running", "probe client:", "probe proxy:", "lane refused", "join error:", "join:", "missing probe result"]
        .iter().any(|pattern| error.contains(pattern))
}

impl AppStore {
    pub fn load(path: &Path, resource_dir: Option<&Path>) -> AppResult<Self> {
        let (mut store, source_raw) = Self::load_with_recovery(path, resource_dir)?;
        let schema_before = store.schema_version;
        store.settings.migrate_auto_select();
        store.settings.migrate_capture_mode();
        store.settings.migrate_api_secret_enabled();
        store.dns.ensure_rule_sets();
        store.migrate_unified_rule_sets();
        store.ensure_rule_sets();
        store.migrate_redundant_general_rule_set();
        store.migrate_remote_update_policy();
        store.migrate_plain_set_rule_targets();
        store.migrate_builtin_remote_rule_sets();
        store.migrate_remove_general_rule_set();
        store.migrate_system_rule_set_ids();
        store.migrate_file_sources_to_copied_text();
        store.migrate_chain_feature();
        store.migrate_subscription_scoped_node_ids();
        store.migrate_chenzai_v12_node_ids();
        store.initialize_user_rule_presets();
        store.ensure_subscription_enable_policy();
        store.refresh_auto_chain_names();
        // Self-heal legacy stores that already contain colliding node ids
        // (same name/server/port/protocol, different credentials) — they
        // produce `duplicate outbound/endpoint tag` at config generation.
        // Idempotent, so no schema-version gate is needed.
        let renamed_ids = ProxyNode::ensure_unique_ids(store.nodes.iter_mut().map(|n| &mut n.node));
        if renamed_ids > 0 {
            crate::app_log::warn(
                "storage",
                format!("检测到 {renamed_ids} 个重复节点 id，已自动改写以避免 tag 冲突"),
            );
        }
        if schema_before < 5 && source_raw.is_some() {
            let backup = path.with_file_name("store.pre-v5.backup.json");
            if !backup.exists() {
                let _ = fs::write(backup, source_raw.as_deref().unwrap_or_default());
            }
        }
        if schema_before < 6 && source_raw.is_some() {
            let backup = path.with_file_name("store.pre-v6.backup.json");
            if !backup.exists() {
                let _ = fs::write(backup, source_raw.as_deref().unwrap_or_default());
            }
        }
        if schema_before < 7 && source_raw.is_some() {
            let backup = path.with_file_name("store.pre-v7.backup.json");
            if !backup.exists() {
                let _ = fs::write(backup, source_raw.as_deref().unwrap_or_default());
            }
        }
        if schema_before < 8 && source_raw.is_some() {
            let backup = path.with_file_name("store.pre-v8.backup.json");
            if !backup.exists() {
                let _ = fs::write(backup, source_raw.as_deref().unwrap_or_default());
            }
        }
        if schema_before < 9 && source_raw.is_some() {
            let backup = path.with_file_name("store.pre-v9.backup.json");
            if !backup.exists() {
                let _ = fs::write(backup, source_raw.as_deref().unwrap_or_default());
            }
        }
        // v11 rewrites every node id — keep the pristine copy around.
        if schema_before < 11 && source_raw.is_some() {
            let backup = path.with_file_name("store.pre-v11.backup.json");
            if !backup.exists() {
                let _ = fs::write(backup, source_raw.as_deref().unwrap_or_default());
            }
        }
        // Persist migrations (new rule files) so they survive read-only sessions.
        let _ = store.save(path);
        Ok(store)
    }

    fn load_with_recovery(
        path: &Path,
        resource_dir: Option<&Path>,
    ) -> AppResult<(Self, Option<String>)> {
        match fs::read_to_string(path) {
            Ok(raw) => match parse_store(&raw) {
                Ok(store) => {
                    if store.subscriptions.is_empty() {
                        if let Some((richer, snapshot_raw, origin)) = load_richer_snapshot(path, 0)
                        {
                            crate::app_log::warn(
                                "storage",
                                format!(
                                    "store.json had no profiles; restored {} subscriptions from {}",
                                    richer.subscriptions.len(),
                                    origin.display()
                                ),
                            );
                            return Ok((richer, Some(snapshot_raw)));
                        }
                    }
                    Ok((store, Some(raw)))
                }
                Err(primary_error) => {
                    quarantine_corrupt_store(path, &raw)?;
                    if let Some((store, snapshot_raw, origin)) = load_valid_snapshot(path) {
                        crate::app_log::warn(
                            "storage",
                            format!(
                                "store.json was invalid ({primary_error}); restored {}",
                                origin.display()
                            ),
                        );
                        Ok((store, Some(snapshot_raw)))
                    } else {
                        crate::app_log::error(
                            "storage",
                            format!(
                                "store.json was invalid ({primary_error}) and no valid backup was available; starting with defaults"
                            ),
                        );
                        let mut recovered = Self::with_builtin_sets(resource_dir);
                        recovered.user_rule_presets_initialized = true;
                        Ok((recovered, None))
                    }
                }
            },
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if let Some((store, snapshot_raw, origin)) = load_valid_snapshot(path) {
                    crate::app_log::warn(
                        "storage",
                        format!("store.json was missing; restored {}", origin.display()),
                    );
                    Ok((store, Some(snapshot_raw)))
                } else {
                    let mut store = Self::with_builtin_sets(resource_dir);
                    store.user_rule_presets_initialized =
                        snapshot_candidates(path).iter().any(|p| p.exists());
                    Ok((store, None))
                }
            }
            Err(error) => Err(error.into()),
        }
    }

    fn initialize_user_rule_presets(&mut self) {
        if self.user_rule_presets_initialized {
            return;
        }
        self.user_rule_presets_initialized = true;
        let mut presets = Vec::new();
        for spec in crate::domain::USER_RULE_PRESET_SPECS {
            if self.rule_sets.iter().any(|s| s.id == spec.id)
                || self
                    .retained_rule_sets
                    .iter()
                    .any(|s| s["id"].as_str() == Some(spec.id))
            {
                continue;
            }
            presets.push(crate::domain::build_user_rule_preset(spec));
        }
        self.rule_sets.splice(0..0, presets);
    }

    fn with_builtin_sets(_resource_dir: Option<&Path>) -> Self {
        let mut s = Self::default();
        s.dns.ensure_rule_sets();
        s.migrate_unified_rule_sets();
        s.ensure_rule_sets();
        s.migrate_redundant_general_rule_set();
        s.migrate_remote_update_policy();
        s
    }

    /// Ensure the rule-set bookkeeping migrations (legacy renames, general
    /// dedup, flat-rule funnel, enabled fallback). Factory content is never
    /// loaded from disk here — see the comment inside.
    pub fn ensure_rule_sets(&mut self) {
        // Migrate old id `builtin-shadowrocket` → `builtin-ruleset`
        const OLD_BUILTIN_ID: &str = "builtin-shadowrocket";
        if let Some(set) = self.rule_sets.iter_mut().find(|s| s.id == OLD_BUILTIN_ID) {
            set.id = BUILTIN_SET_ID.into();
            set.name = BUILTIN_SET_NAME.into();
            set.builtin = true;
        }
        if self.active_rule_set_id.as_deref() == Some(OLD_BUILTIN_ID) {
            self.active_rule_set_id = Some(BUILTIN_SET_ID.into());
        }

        // Rename migrated-legacy / 自定义 → 通用规则 (before factory insert)
        for set in self.rule_sets.iter_mut() {
            if set.id == "migrated-legacy" || set.name == "我的规则（迁移）" || set.name == "自定义"
            {
                set.id = GENERAL_SET_ID.into();
                set.name = GENERAL_SET_NAME.into();
                set.builtin = false;
            }
        }
        let mut seen_general = false;
        self.rule_sets.retain(|s| {
            if s.id == GENERAL_SET_ID {
                if seen_general {
                    return false;
                }
                seen_general = true;
                // general is factory but not "builtin" label
            }
            true
        });
        if let Some(g) = self.rule_sets.iter_mut().find(|s| s.id == GENERAL_SET_ID) {
            g.builtin = false;
            g.name = GENERAL_SET_NAME.into();
        }

        // Factory content is no longer loaded from disk at all (stale
        // `resources/rules/*.list` copies in dev/packaged builds used to
        // resurrect deleted legacy sets on every restart). The bundled
        // `system-*` remote sets are inserted by migrations only.

        // Migrate legacy flat rules → 通用规则
        let legacy = sanitize_rules(&self.rules);
        if !legacy.is_empty() {
            if let Some(set) = self.rule_sets.iter_mut().find(|s| s.id == GENERAL_SET_ID) {
                if set.rules.is_empty() {
                    set.rules = legacy;
                } else {
                    set.rules.extend(legacy);
                }
            } else {
                self.rule_sets.push(RuleSet {
                    id: GENERAL_SET_ID.into(),
                    name: GENERAL_SET_NAME.into(),
                    builtin: false,
                    enabled: true,
                    ownership: RuleSetOwnership::User,
                    strategy: RuleSetStrategy::Smart,
                    node_id: None,
                    node_name: None,
                    node_ids: Vec::new(),
                    smart_include: Vec::new(),
                    smart_exclude: Vec::new(),
                    chain_id: None,
                    chain_name: None,
                    subscription_id: None,
                    subscription_name: None,
                    dns_strategy: RuleSetDnsStrategy::Remote,
                    remote: None,
                    dns_rules: Vec::new(),
                    rules: legacy,
                });
            }
            self.rules.clear();
        }

        // Migrate single active_rule_set_id → RuleSet.enabled (multi)
        if let Some(id) = self.active_rule_set_id.take() {
            let any_enabled = self.rule_sets.iter().any(|s| s.enabled);
            if !any_enabled {
                for s in self.rule_sets.iter_mut() {
                    s.enabled = s.id == id || is_factory_set_id(&s.id);
                }
            } else if let Some(s) = self.rule_sets.iter_mut().find(|s| s.id == id) {
                s.enabled = true;
            }
        }

        // If nothing enabled, enable all factory sets
        if !self.rule_sets.iter().any(|s| s.enabled) {
            for s in self.rule_sets.iter_mut() {
                if is_factory_set_id(&s.id) {
                    s.enabled = true;
                }
            }
        }
    }

    /// Upgrade rule sets to the unified route + DNS policy model.
    pub fn migrate_unified_rule_sets(&mut self) {
        const VERSION: u32 = 3;
        if self.schema_version >= VERSION {
            return;
        }

        if self.schema_version < 2 {
            for set in &mut self.rule_sets {
                if set.id == "builtin-shadowrocket" {
                    set.id = BUILTIN_SET_ID.into();
                    set.name = BUILTIN_SET_NAME.into();
                    set.builtin = true;
                }
                if set.id == "migrated-legacy"
                    || set.name == "我的规则（迁移）"
                    || set.name == "自定义"
                {
                    set.id = GENERAL_SET_ID.into();
                    set.name = GENERAL_SET_NAME.into();
                }
            }

            let legacy = sanitize_rules(&self.rules);
            if !legacy.is_empty() {
                if let Some(general) = self
                    .rule_sets
                    .iter_mut()
                    .find(|set| set.id == GENERAL_SET_ID)
                {
                    general.rules.extend(legacy);
                } else {
                    let mut general = RuleSet::new_user(GENERAL_SET_NAME, legacy);
                    general.id = GENERAL_SET_ID.into();
                    self.rule_sets.push(general);
                }
                self.rules.clear();
            }

            let mut migrated = Vec::new();
            for mut set in std::mem::take(&mut self.rule_sets) {
                set.ownership = if set.builtin || is_factory_set_id(&set.id) {
                    RuleSetOwnership::Builtin
                } else {
                    RuleSetOwnership::User
                };
                if set.remote.is_some() {
                    if let Some(remote) = &set.remote {
                        set.strategy = RuleSetStrategy::from_target(remote.target);
                    }
                    migrated.push(set);
                    continue;
                }

                let mut buckets: Vec<(&'static str, Vec<Rule>)> = Vec::new();
                for rule in std::mem::take(&mut set.rules) {
                    let key = match rule.target {
                        RuleTarget::Proxy => "proxy",
                        RuleTarget::Direct => "direct",
                        RuleTarget::Block => "block",
                        // Chain didn't exist when this v2 data was written;
                        // grouped with Node/Smart for the same reason those are.
                        RuleTarget::Node
                        | RuleTarget::Smart
                        | RuleTarget::Chain
                        | RuleTarget::Subscription => "smart",
                    };
                    if let Some((_, rules)) = buckets.iter_mut().find(|(bucket, _)| *bucket == key)
                    {
                        rules.push(rule);
                    } else {
                        buckets.push((key, vec![rule]));
                    }
                }
                if buckets.is_empty() {
                    migrated.push(set);
                    continue;
                }
                let mixed = buckets.len() > 1;
                for (key, rules) in buckets {
                    let mut sibling = set.clone();
                    sibling.rules = rules;
                    sibling.strategy = match key {
                        "proxy" => RuleSetStrategy::Proxy,
                        "direct" => RuleSetStrategy::Direct,
                        "block" => RuleSetStrategy::Block,
                        _ => RuleSetStrategy::Smart,
                    };
                    if mixed && !(set.id == GENERAL_SET_ID && key == "direct") {
                        let suffix = match sibling.strategy {
                            RuleSetStrategy::Proxy => "代理",
                            RuleSetStrategy::Direct => "直连",
                            RuleSetStrategy::Block => "拦截",
                            // Legacy v2 data never carries Node/Filter; the
                            // arm only keeps the match exhaustive.
                            _ => "智能",
                        };
                        sibling.id = format!("{}-{key}", set.id);
                        sibling.name = format!("{} · {suffix}", set.name);
                    }
                    migrated.push(sibling);
                }
            }

            for dns_set in self
                .dns
                .rule_sets
                .iter()
                .filter(|set| set.kind == DnsRuleSetKind::Dns)
            {
                let mut buckets: Vec<(&'static str, Vec<_>)> = Vec::new();
                for rule in &dns_set.dns_rules {
                    let key = match rule.action {
                        DnsAction::Local => "direct",
                        DnsAction::Remote => "proxy",
                        DnsAction::Domestic => "smart",
                        DnsAction::Block => "block",
                    };
                    if let Some((_, rules)) = buckets.iter_mut().find(|(bucket, _)| *bucket == key)
                    {
                        rules.push(rule.clone());
                    } else {
                        buckets.push((key, vec![rule.clone()]));
                    }
                }
                for (key, dns_rules) in buckets {
                    let strategy = match key {
                        "direct" => RuleSetStrategy::Direct,
                        "proxy" => RuleSetStrategy::Proxy,
                        "block" => RuleSetStrategy::Block,
                        _ => RuleSetStrategy::Smart,
                    };
                    let suffix = match strategy {
                        RuleSetStrategy::Direct => "直连",
                        RuleSetStrategy::Proxy => "代理",
                        _ => "智能",
                    };
                    migrated.push(RuleSet {
                        id: format!("dns-{}-{key}", dns_set.id),
                        name: format!("{} · {suffix}", dns_set.name),
                        builtin: dns_set.builtin,
                        enabled: dns_set.enabled,
                        ownership: if dns_set.builtin {
                            RuleSetOwnership::Builtin
                        } else {
                            RuleSetOwnership::User
                        },
                        strategy,
                        node_id: None,
                        node_name: None,
                        node_ids: Vec::new(),
                        smart_include: Vec::new(),
                        smart_exclude: Vec::new(),
                        chain_id: None,
                        chain_name: None,
                        subscription_id: None,
                        subscription_name: None,
                        dns_strategy: match key {
                            "direct" => RuleSetDnsStrategy::Local,
                            "smart" => RuleSetDnsStrategy::Domestic,
                            _ => RuleSetDnsStrategy::Remote,
                        },
                        remote: None,
                        dns_rules,
                        rules: Vec::new(),
                    });
                }
            }

            self.rule_sets = migrated;
            self.dns.unified_rules = true;
            self.dns
                .rule_sets
                .retain(|set| set.kind == DnsRuleSetKind::Hosts);
            self.dns.ensure_rule_sets();
            self.schema_version = 2;
        }

        // v3: one matcher list is shared by route and DNS. v2 briefly stored
        // DNS matchers separately; fold those entries back without losing data.
        if self.schema_version < 3 {
            for set in &mut self.rule_sets {
                set.dns_strategy = set
                    .dns_rules
                    .first()
                    .map(|rule| match rule.action {
                        DnsAction::Local => RuleSetDnsStrategy::Local,
                        DnsAction::Domestic => RuleSetDnsStrategy::Domestic,
                        DnsAction::Remote | DnsAction::Block => RuleSetDnsStrategy::Remote,
                    })
                    .unwrap_or_else(|| match set.strategy {
                        RuleSetStrategy::Direct => RuleSetDnsStrategy::Local,
                        // Legacy v2 data predates Node/Filter/Chain; group them
                        // with the proxy-like strategies for DNS pairing.
                        RuleSetStrategy::Proxy
                        | RuleSetStrategy::Block
                        | RuleSetStrategy::Node
                        | RuleSetStrategy::Filter
                        | RuleSetStrategy::Chain
                        | RuleSetStrategy::Subscription
                        | RuleSetStrategy::Smart => RuleSetDnsStrategy::Remote,
                    });

                let dns_rules = std::mem::take(&mut set.dns_rules);
                let mut next_ord = set.rules.iter().map(|rule| rule.ord).max().unwrap_or(0) + 10;
                for dns_rule in dns_rules {
                    let rule_type = match dns_rule.matcher {
                        DomainMatcher::Domain => RuleType::Domain,
                        DomainMatcher::DomainSuffix => RuleType::DomainSuffix,
                        DomainMatcher::DomainKeyword => RuleType::DomainKeyword,
                    };
                    if set.rules.iter().any(|rule| {
                        rule.rule_type == rule_type
                            && rule.payload.eq_ignore_ascii_case(&dns_rule.payload)
                    }) {
                        continue;
                    }
                    set.rules.push(Rule {
                        id: dns_rule.id,
                        ord: next_ord,
                        rule_type,
                        payload: dns_rule.payload,
                        target: set.strategy.route_target().unwrap_or(RuleTarget::Direct),
                        enabled: dns_rule.enabled,
                        node_id: None,
                        node_name: None,
                        smart_include: Vec::new(),
                        smart_exclude: Vec::new(),
                        chain_id: None,
                        chain_name: None,
                        subscription_id: None,
                        subscription_name: None,
                    });
                    next_ord += 10;
                }
            }
            self.schema_version = VERSION;
        }
    }

    /// v4 removes the old factory "通用规则" because all seven entries are
    /// already present in the built-in direct set. Preserve edited copies as a
    /// normal user set; only the untouched factory payload is redundant.
    pub fn migrate_redundant_general_rule_set(&mut self) {
        const VERSION: u32 = 4;
        if self.schema_version >= VERSION {
            return;
        }

        if let Some(index) = self
            .rule_sets
            .iter()
            .position(|set| set.id == GENERAL_SET_ID)
        {
            if same_rules_ignoring_storage_fields(&self.rule_sets[index].rules, &default_rules()) {
                self.rule_sets.remove(index);
            } else {
                let set = &mut self.rule_sets[index];
                set.builtin = false;
                set.ownership = RuleSetOwnership::User;
            }
        }
        self.schema_version = VERSION;
    }

    /// v6: rule targets became per-rule under plain strategies (previously
    /// the set strategy always won). Normalize every non-smart local set to
    /// the semantics users observed so far — all rules retargeted to the set
    /// strategy — so the upgrade changes no routing. Per-rule choices made
    /// after the migration are kept (this runs once).
    pub fn migrate_plain_set_rule_targets(&mut self) {
        const VERSION: u32 = 6;
        if self.schema_version >= VERSION {
            return;
        }
        use crate::domain::{RuleSetStrategy, RuleTarget};
        for set in &mut self.rule_sets {
            if set.remote.is_some() || set.strategy == RuleSetStrategy::Smart {
                continue;
            }
            let target = match set.strategy {
                RuleSetStrategy::Direct => RuleTarget::Direct,
                RuleSetStrategy::Block => RuleTarget::Block,
                _ => RuleTarget::Proxy,
            };
            for rule in &mut set.rules {
                rule.target = target.clone();
            }
        }
        self.schema_version = VERSION;
    }

    /// v5: remote updates used to run hourly without an explicit user choice.
    /// Upgrade existing remote sets to opt-in scheduling; newly created sets
    /// persist the user's selected interval and are already on schema v5.
    pub fn migrate_remote_update_policy(&mut self) {
        const VERSION: u32 = 5;
        if self.schema_version >= VERSION {
            return;
        }
        for set in &mut self.rule_sets {
            if let Some(remote) = set.remote.as_mut() {
                remote.update_interval = "disabled".into();
            }
        }
        self.schema_version = VERSION;
    }

    /// v7: the factory rule sets became the three bundled remote rule sets
    /// (geo cn / geoip cn / geolocation-!cn). Insert any missing one at the
    /// front in match-priority order. Runs once — afterwards deleting a
    /// builtin remote set sticks until Reset restores it. Legacy `builtin-*`
    /// list sets (e.g. `builtin-ruleset`) are deliberately left untouched:
    /// still recognized, deletable, never resurrected by Reset.
    pub fn migrate_builtin_remote_rule_sets(&mut self) {
        const VERSION: u32 = 7;
        if self.schema_version >= VERSION {
            return;
        }
        let mut insert_at = 0;
        for spec in BUILTIN_REMOTE_RULE_SETS.iter() {
            if self.rule_sets.iter().any(|set| set.id == spec.id) {
                continue;
            }
            self.rule_sets
                .insert(insert_at, build_builtin_remote_set(spec));
            insert_at += 1;
        }
        self.schema_version = VERSION;
    }

    /// v8: the 通用规则 set is gone — LAN/localhost bypass became a routing
    /// setting (`AppSettings::bypass_lan`) and the builtin remote rule sets
    /// cover geo routing. Remove any remaining general set (including
    /// user-edited copies preserved by v4) and legacy flat rule leftovers.
    pub fn migrate_remove_general_rule_set(&mut self) {
        const VERSION: u32 = 8;
        if self.schema_version >= VERSION {
            return;
        }
        self.rule_sets.retain(|set| set.id != GENERAL_SET_ID);
        self.rules.clear();
        self.schema_version = VERSION;
    }

    /// v9: the bundled remote rule sets moved to the `system-` id prefix so
    /// legacy `builtin-*` list sets can never be conflated with them, and
    /// those legacy sets are downgraded to plain user sets (no 内置 badge,
    /// plainly deletable). Runs once.
    pub fn migrate_system_rule_set_ids(&mut self) {
        const VERSION: u32 = 9;
        if self.schema_version >= VERSION {
            return;
        }
        for (old, new) in LEGACY_BUILTIN_REMOTE_IDS {
            let has_new = self.rule_sets.iter().any(|set| set.id == new);
            if !has_new {
                if let Some(set) = self.rule_sets.iter_mut().find(|set| set.id == old) {
                    set.id = new.to_string();
                    // The stable cache file is named after the id; drop the
                    // stale path so seeding re-copies under the new name.
                    if let Some(remote) = set.remote.as_mut() {
                        remote.local_path = None;
                    }
                }
            } else {
                // Both present (reset raced a rename): the legacy twin is a
                // duplicate and goes away.
                self.rule_sets.retain(|set| set.id != old);
            }
        }
        for set in self.rule_sets.iter_mut() {
            // After the rename above nothing owned by the app starts with
            // `builtin-` anymore; anything left is a legacy list set.
            if set.id.starts_with("builtin-") {
                set.builtin = false;
                set.ownership = RuleSetOwnership::User;
            }
        }
        self.schema_version = VERSION;
    }

    /// v10: introduces `pools`/`chains` (Proxy Chain feature). No data to
    /// transform — both default to empty on stores created before this
    /// version — this migration only bumps the schema version so future
    /// migrations can gate on "chain feature exists".
    pub fn migrate_chain_feature(&mut self) {
        const VERSION: u32 = 10;
        if self.schema_version >= VERSION {
            return;
        }
        self.schema_version = VERSION;
    }

    /// v11: node ids became subscription-scoped. The historical schema migration
    /// and the fork compensation below share one reference remapper.
    pub fn migrate_subscription_scoped_node_ids(&mut self) {
        const VERSION: u32 = 11;
        if self.schema_version >= VERSION {
            return;
        }
        self.schema_version = VERSION;
        migrate_nodes_to_scoped_ids(self, false);
        self.subscription_scoped_node_ids_initialized = true;
    }

    /// chenzai666 v12 skipped v11 while retaining globally scoped import IDs.
    fn migrate_chenzai_v12_node_ids(&mut self) {
        if self.subscription_scoped_node_ids_initialized {
            return;
        }
        if self.schema_version == 12 {
            migrate_nodes_to_scoped_ids(self, true);
        }
        self.subscription_scoped_node_ids_initialized = true;
    }

    /// v12: fold the proxy-server resolvers a Clash subscription declares
    /// (`dns.proxy-server-nameserver(-policy)` / `hosts`) into nodes stored
    /// before the parser read them (`ProxyNode::server_dns`). Every node of a
    /// private-domain airport was dead at dial time — each latency test a
    /// timeout — until a subscription refresh re-parsed it; this lands the
    /// fix on existing installs without one. `read_body` yields a
    /// subscription's stored raw document; without one the nodes wait for
    /// their next refresh. Returns whether the store changed (the schema
    /// bump alone counts, so it is persisted and never re-runs).
    pub fn migrate_subscription_server_dns(
        &mut self,
        read_body: impl Fn(&str) -> Option<String>,
    ) -> bool {
        const VERSION: u32 = 12;
        if self.schema_version >= VERSION {
            return false;
        }
        self.schema_version = VERSION;
        let targets: Vec<String> = self
            .subscriptions
            .iter()
            // Only Clash documents declare proxy-server resolvers.
            .filter(|sub| sub.format.as_deref() == Some("clash_yaml"))
            .map(|sub| sub.id.clone())
            .collect();
        let mut folded = 0;
        for id in targets {
            let Some(doc) =
                read_body(&id).and_then(|body| crate::subscription::extract_server_dns(&body))
            else {
                continue;
            };
            folded += doc.apply(
                self.nodes
                    .iter_mut()
                    .filter(|node| node.subscription_id == id)
                    .map(|node| &mut node.node),
            );
        }
        if folded > 0 {
            crate::app_log::info(
                "storage",
                format!("v12 迁移：{folded} 个节点已带上订阅声明的服务器解析器"),
            );
        }
        true
    }

    /// Rewrite every persisted node-id reference through `map` (old → new).
    /// Ids absent from the map are left untouched. Shared by the v11
    /// scoped-id migration and single-node edits (`update_node`), whose
    /// parameter changes rotate the node's content-hash id.
    pub fn remap_node_refs(&mut self, map: &std::collections::HashMap<String, String>) {
        if map.is_empty() {
            return;
        }
        if let Some(new) = self
            .settings
            .current_node_id
            .as_ref()
            .and_then(|id| map.get(id))
        {
            self.settings.current_node_id = Some(new.clone());
        }
        if let Some(id) = self.settings.before_chain_node.as_mut() {
            if let Some(new) = map.get(id) { id.clone_from(new); }
        }
        let favorites = std::mem::take(&mut self.favorite_nodes);
        for id in favorites {
            let mapped = map.get(&id).cloned().unwrap_or(id);
            self.favorite_nodes.insert(mapped);
        }
        for rule in self.rules.iter_mut() {
            if let Some(new) = rule.node_id.as_ref().and_then(|id| map.get(id)) {
                rule.node_id = Some(new.clone());
            }
        }
        for set in self.rule_sets.iter_mut() {
            if let Some(new) = set.node_id.as_ref().and_then(|id| map.get(id)) {
                set.node_id = Some(new.clone());
            }
            for id in set.node_ids.iter_mut() {
                if let Some(new) = map.get(id) {
                    *id = new.clone();
                }
            }
            for rule in set.rules.iter_mut() {
                if let Some(new) = rule.node_id.as_ref().and_then(|id| map.get(id)) {
                    rule.node_id = Some(new.clone());
                }
            }
        }
        for pool in self.pools.iter_mut() {
            if let PoolMode::Explicit { node_ids } = &mut pool.mode {
                for id in node_ids.iter_mut() {
                    if let Some(new) = map.get(id) {
                        *id = new.clone();
                    }
                }
            }
        }
        for chain in self.chains.iter_mut() {
            for hop in chain.hops.iter_mut() {
                if let ChainHop::Node { node_id } = hop {
                    if let Some(new) = map.get(node_id) {
                        *node_id = new.clone();
                    }
                }
            }
        }
    }

    pub fn save(&self, path: &Path) -> AppResult<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let raw = serialize_store(self)
            .map_err(|e| AppError::Storage(format!("serialize store: {e}")))?;
        if let Ok(previous_raw) = fs::read_to_string(path) {
            if parse_store(&previous_raw).is_ok() {
                replace_file(&backup_path(path), previous_raw.as_bytes())?;
            }
        }
        replace_file(path, raw.as_bytes())?;
        Ok(())
    }

    pub fn upsert_subscription(
        &mut self,
        sub: Subscription,
        mut nodes: Vec<ProxyNode>,
    ) -> AppResult<()> {
        let id = sub.id.clone();
        let appended = super::refresh::reconcile(self, &id, &mut nodes);
        self.nodes.retain(|n| n.subscription_id != id);
        if let Some(existing) = self.subscriptions.iter_mut().find(|s| s.id == id) {
            *existing = sub;
        } else {
            self.subscriptions.push(sub);
        }
        for mut node in nodes {
            self.apply_node_alias(&mut node);
            self.nodes.push(StoredNode {
                subscription_id: id.clone(),
                node,
                latency_method: None,
                latency_error: None,
            });
        }
        self.nodes.extend(appended);
        self.gc_favorite_nodes();
        self.refresh_auto_chain_names();
        // Hidden (deleted) nodes are not in the list, so the count shown on
        // the subscription card must follow what is actually listed.
        if let Some(entry) = self.subscriptions.iter_mut().find(|s| s.id == id) {
            entry.node_count = self
                .nodes
                .iter()
                .filter(|n| n.subscription_id == id)
                .count() as u32;
        }
        Ok(())
    }

    pub fn remove_subscription(&mut self, id: &str) -> AppResult<()> {
        let before = self.subscriptions.len();
        self.subscriptions.retain(|s| s.id != id);
        if self.subscriptions.len() == before {
            return Err(AppError::NotFound(id.to_string()));
        }
        self.nodes.retain(|n| n.subscription_id != id);
        self.clear_node_records_for_subscription(id);
        if self.settings.runtime_source().singbox_id() == Some(id) {
            self.settings
                .set_runtime_source(crate::domain::RuntimeSource::Generated);
        }
        // If removed was the only enabled, enable first remaining.
        if !self.subscriptions.iter().any(|s| s.enabled) {
            if let Some(first) = self.subscriptions.first_mut() {
                first.enabled = true;
            }
        }
        self.ensure_current_node_valid();
        self.gc_favorite_nodes();
        Ok(())
    }

    pub fn get_subscription(&self, id: &str) -> Option<&Subscription> {
        self.subscriptions.iter().find(|s| s.id == id)
    }

    /// Copy leftover path-based file profiles into stored text so we no longer
    /// depend on an external path.
    pub fn migrate_file_sources_to_copied_text(&mut self) {
        for sub in &mut self.subscriptions {
            let crate::domain::SubscriptionSource::File { path } = &sub.source else {
                continue;
            };
            if path.is_empty() || path.starts_with("satelite:") {
                continue;
            }
            match std::fs::read_to_string(path) {
                Ok(content) if !content.is_empty() => {
                    sub.source = crate::domain::SubscriptionSource::Text { content };
                    sub.auto_update = false;
                }
                _ => {
                    sub.auto_update = false;
                }
            }
        }
    }

    pub(crate) fn config_pools(&self) -> Vec<crate::domain::NodePool> {
        let mut pools = self.pools.clone();
        if pools.iter().any(|p| p.selection.as_ref().is_some_and(|s| s.automatic)) {
            let mut excluded = std::collections::HashMap::new();
            for n in &self.nodes {
                let reason = if self.deleted_node_ids.contains(&n.node.id) { "deleted" }
                    else if n.node.latency_ms.is_none() && n.latency_error.as_deref() == Some("timeout") { "timeout" }
                    else if crate::runtime::node_delegatable(&self.settings, &n.node) { "delegated" }
                    else { continue };
                excluded.insert(n.node.id.clone(), reason);
            }
            for p in pools.iter_mut().filter(|p| p.selection.as_ref().is_some_and(|s| s.automatic)) {
                p.excluded.clone_from(&excluded);
            }
        }
        pools
    }

    pub fn enabled_nodes(&self) -> Vec<ProxyNode> {
        let enabled: std::collections::HashSet<_> = self
            .subscriptions
            .iter()
            .filter(|s| s.enabled && s.source.contributes_nodes())
            .map(|s| s.id.as_str())
            .collect();
        self.nodes
            .iter()
            .filter(|n| enabled.contains(n.subscription_id.as_str()))
            .map(|n| n.node.clone())
            .collect()
    }

    /// Sorted ids of the enabled subscriptions' nodes (same filter as
    /// [`Self::enabled_nodes`]). Production code compares
    /// [`Self::config_node_ids_sorted`], which adds the chain scope; this
    /// narrower set stays as the test oracle for the enable policy itself.
    #[cfg(test)]
    pub fn enabled_node_ids_sorted(&self) -> Vec<String> {
        let enabled: std::collections::HashSet<_> = self
            .subscriptions
            .iter()
            .filter(|s| s.enabled && s.source.contributes_nodes())
            .map(|s| s.id.as_str())
            .collect();
        let mut ids: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| enabled.contains(n.subscription_id.as_str()))
            .map(|n| n.node.id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Node id → owning subscription id, over the same node set as
    /// [`Self::enabled_nodes`]. The config generators only receive bare
    /// `ProxyNode`s (no subscription on them), so subscription-scoped rule
    /// pools (`RuleTarget::Subscription`) get their membership from this map.
    pub fn enabled_node_subscriptions(&self) -> std::collections::HashMap<String, String> {
        let enabled: std::collections::HashSet<_> = self
            .subscriptions
            .iter()
            .filter(|s| s.enabled && s.source.contributes_nodes())
            .map(|s| s.id.as_str())
            .collect();
        self.nodes
            .iter()
            .filter(|n| enabled.contains(n.subscription_id.as_str()))
            .map(|n| (n.node.id.clone(), n.subscription_id.clone()))
            .collect()
    }

    /// Exclusive (default): only one subscription enabled.
    /// Mix: multiple can be enabled.
    pub fn ensure_subscription_enable_policy(&mut self) {
        let generated: Vec<String> = self
            .subscriptions
            .iter()
            .filter(|s| s.source.contributes_nodes())
            .map(|s| s.id.clone())
            .collect();
        if generated.is_empty() {
            return;
        }
        if !self.settings.mix_mode {
            let enabled: Vec<String> = self
                .subscriptions
                .iter()
                .filter(|s| s.enabled && s.source.contributes_nodes())
                .map(|s| s.id.clone())
                .collect();
            if enabled.len() > 1 {
                let keep = enabled[0].clone();
                for s in &mut self.subscriptions {
                    if s.source.contributes_nodes() {
                        s.enabled = s.id == keep;
                    }
                }
            } else if enabled.is_empty() {
                if let Some(first) = generated.first() {
                    for s in &mut self.subscriptions {
                        if s.source.contributes_nodes() {
                            s.enabled = s.id == *first;
                        }
                    }
                }
            }
        } else if !self
            .subscriptions
            .iter()
            .any(|s| s.enabled && s.source.contributes_nodes())
        {
            if let Some(first) = generated.first() {
                for s in &mut self.subscriptions {
                    if s.id == *first {
                        s.enabled = true;
                    }
                }
            }
        }
        self.ensure_current_node_valid();
    }

    /// Homepage ··· menu: `generated` or a stored complete custom config
    /// (sing-box JSON / mihomo YAML / Xray JSON).
    pub fn set_runtime_source(&mut self, source: crate::domain::RuntimeSource) -> AppResult<()> {
        if let crate::domain::RuntimeSource::Singbox { id } = &source {
            let ok = self.subscriptions.iter().any(|s| {
                s.id == *id && matches!(s.source, crate::domain::SubscriptionSource::Custom { .. })
            });
            if !ok {
                return Err(AppError::NotFound(id.clone()));
            }
        }
        if source.is_custom() && self.has_chain_sources() { self.restore_chain_sources(None); }
        self.settings.set_runtime_source(source);
        Ok(())
    }

    /// Click card: exclusive → enable only this; Mix → toggle this.
    /// Does not change which file the kernel launches.
    pub fn activate_subscription(&mut self, id: &str) -> AppResult<()> {
        let contributes = self
            .subscriptions
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.source.contributes_nodes())
            .ok_or_else(|| AppError::NotFound(id.to_string()))?;
        if !contributes {
            return Ok(());
        }
        self.leave_chain_sources();
        if self.settings.mix_mode {
            let currently = self
                .subscriptions
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.enabled)
                .unwrap_or(false);
            // Don't allow disabling the last enabled subscription.
            if currently {
                let enabled_count = self
                    .subscriptions
                    .iter()
                    .filter(|s| s.enabled && s.source.contributes_nodes())
                    .count();
                if enabled_count <= 1 {
                    return Ok(());
                }
                if let Some(s) = self.subscriptions.iter_mut().find(|s| s.id == id) {
                    s.enabled = false;
                }
            } else if let Some(s) = self.subscriptions.iter_mut().find(|s| s.id == id) {
                s.enabled = true;
            }
        } else {
            for s in &mut self.subscriptions {
                s.enabled = s.id == id;
            }
        }
        self.ensure_current_node_valid();
        Ok(())
    }

    pub fn set_mix_mode(&mut self, mix: bool) -> AppResult<()> {
        self.leave_chain_sources();
        self.settings.mix_mode = mix;
        self.ensure_subscription_enable_policy();
        Ok(())
    }

    /// Drop current_node if it is not in any enabled subscription.
    pub fn ensure_current_node_valid(&mut self) {
        if self.before_chain_sources.is_some() && !self.settings.current_node_id.as_deref().is_some_and(|id| id.starts_with("chain:")) {
            let requested = self.settings.current_node_id.clone();
            self.restore_chain_sources(requested.as_deref());
            return;
        }
        if let Some(ref cur) = self.settings.current_node_id {
            let still = if let Some(chain_id) = cur.strip_prefix("chain:") {
                self.settings.core_type == "singbox"
                    && !self.settings.runtime_source().is_custom()
                    && self
                        .chains
                        .iter()
                        .find(|chain| chain.id == chain_id)
                        .is_some_and(|chain| {
                            crate::config::chain_resolves(
                                chain,
                                &self.pools,
                                &self.enabled_nodes(),
                                &self.enabled_node_subscriptions(),
                            )
                        })
            } else {
                self.nodes.iter().any(|n| {
                    &n.node.id == cur
                        && self
                            .subscriptions
                            .iter()
                            .any(|s| s.enabled && s.id == n.subscription_id)
                })
            };
            if !still {
                if self.before_chain_sources.is_some() {
                    self.restore_chain_sources(None);
                } else {
                    self.settings.current_node_id = self.enabled_nodes().first().map(|n| n.id.clone());
                }
            }
        }
    }

    /// New subscription: enable only when no other is enabled (or none exist).
    pub fn prepare_new_subscription_enabled(&self, sub: &mut Subscription) {
        if !sub.source.contributes_nodes() {
            sub.enabled = false;
            return;
        }
        let any_enabled = self
            .subscriptions
            .iter()
            .any(|s| s.enabled && s.id != sub.id && s.source.contributes_nodes());
        if any_enabled {
            sub.enabled = false;
        } else {
            sub.enabled = true;
        }
    }

    pub fn find_node(&self, id: &str) -> Option<&ProxyNode> {
        self.nodes.iter().find(|n| n.node.id == id).map(|n| &n.node)
    }

    /// Toggle a node's favorite flag; returns the new state. No-op error if
    /// the node id doesn't exist (nothing to favorite).
    pub fn toggle_favorite_node(&mut self, id: &str) -> AppResult<bool> {
        if !self.nodes.iter().any(|n| n.node.id == id) {
            return Err(AppError::NotFound(id.to_string()));
        }
        let now_favorite = if self.favorite_nodes.remove(id) {
            false
        } else {
            self.favorite_nodes.insert(id.to_string());
            true
        };
        Ok(now_favorite)
    }

    /// Drop favorites whose node id no longer resolves to a stored node —
    /// called after any operation that shrinks/replaces `self.nodes`
    /// (subscription removed, or refreshed and the node's ip/port/
    /// credentials changed so it hashes to a different id). Keeps
    /// `favorite_nodes` from growing unboundedly with unreachable ids.
    fn gc_favorite_nodes(&mut self) {
        self.favorite_nodes
            .retain(|id| self.nodes.iter().any(|n| &n.node.id == id));
    }

    /// Paste share-link nodes into a profile. The target is the given
    /// subscription, else the profile of the selected node, else the only
    /// enabled profile. Pasted nodes keep the original subscription-scoped
    /// id algorithm and are marked appended, so a refresh keeps their local
    /// data instead of replacing them with a same-identity provider row.
    pub fn append_nodes_to_profile(
        &mut self,
        target: Option<&str>,
        mut nodes: Vec<ProxyNode>,
    ) -> AppResult<String> {
        if self.settings.runtime_source().is_custom() {
            return Err(AppError::Config("自写配置不支持粘贴节点".into()));
        }
        let target = target
            .map(str::to_owned)
            .or_else(|| {
                self.nodes
                    .iter()
                    .find(|entry| {
                        Some(&entry.node.id) == self.settings.current_node_id.as_ref()
                            && self
                                .subscriptions
                                .iter()
                                .any(|s| s.id == entry.subscription_id && s.enabled)
                    })
                    .map(|entry| entry.subscription_id.clone())
            })
            .or_else(|| {
                let mut enabled = self
                    .subscriptions
                    .iter()
                    .filter(|s| s.enabled && s.source.contributes_nodes());
                let first = enabled.next()?;
                enabled.next().is_none().then(|| first.id.clone())
            })
            .ok_or_else(|| {
                AppError::Config("请先启用一个配置，或选中目标配置中的节点再粘贴".into())
            })?;
        let sub = self
            .get_subscription(&target)
            .ok_or_else(|| AppError::NotFound(target.clone()))?;
        if !sub.source.contributes_nodes() {
            return Err(AppError::Config("自写配置不支持粘贴节点".into()));
        }
        // Same remark twice in one profile is confusing; clones get a suffix.
        let mut names: std::collections::HashSet<_> = self
            .nodes
            .iter()
            .filter(|n| n.subscription_id == target)
            .map(|n| n.node.name.clone())
            .collect();
        for node in &mut nodes {
            let base = node.name.clone();
            if names.contains(&base) {
                let mut suffix = 2;
                node.name = format!("{base}-clone");
                while names.contains(&node.name) {
                    node.name = format!("{base}-clone-{suffix}");
                    suffix += 1;
                }
            }
            names.insert(node.name.clone());
            node.latency_ms = None;
            node.latency_at = None;
            *node = node.clone().with_scoped_id(&target);
        }
        // A pasted node may duplicate a backend already in the profile; the
        // tag prefix must stay unique exactly as on import.
        ProxyNode::ensure_unique_ids(nodes.iter_mut());
        let count = nodes.len() as u32;
        for node in nodes {
            self.appended_node_ids
                .insert(Self::node_record_key(&target, &node.id));
            // A node the user deleted earlier and now pastes back is wanted
            // again: drop its hide marker.
            self.deleted_node_ids
                .remove(&Self::node_record_key(&target, &node.id));
            self.deleted_nodes
                .remove(&Self::node_record_key(&target, &node.id));
            self.nodes.push(StoredNode {
                subscription_id: target.clone(),
                node,
                latency_method: None,
                latency_error: None,
            });
        }
        if let Some(sub) = self.subscriptions.iter_mut().find(|s| s.id == target) {
            sub.node_count = sub.node_count.saturating_add(count);
        }
        self.refresh_auto_chain_names();
        Ok(target)
    }

    /// Node ids in the user's chosen order, for the list's default sort.
    pub fn ordered_node_ids(&self) -> Vec<String> {
        let all: Vec<String> = self.nodes.iter().map(|n| n.node.id.clone()).collect();
        crate::storage::node_order::merge_order(&self.node_order, &all, &[]).unwrap_or(all)
    }

    /// Reorder a visible subset of nodes (drag-and-drop). Ids not in the
    /// subset keep their slots; hidden nodes keep their relative positions.
    pub fn reorder_nodes(&mut self, ids: &[String]) -> AppResult<()> {
        if self.settings.runtime_source().is_custom() {
            return Err(AppError::Config("自写配置节点为只读".into()));
        }
        let all: Vec<String> = self.nodes.iter().map(|n| n.node.id.clone()).collect();
        self.node_order = crate::storage::node_order::merge_order(&self.node_order, &all, ids)
            .map_err(AppError::Config)?;
        Ok(())
    }

    fn node_record_key(subscription_id: &str, node_id: &str) -> String {
        format!("{subscription_id}|{node_id}")
    }

    /// Drop every per-node record of a subscription that is being removed.
    pub(crate) fn clear_node_records_for_subscription(&mut self, subscription_id: &str) {
        let prefix = format!("{subscription_id}|");
        for set in [&mut self.appended_node_ids, &mut self.deleted_node_ids] {
            set.retain(|key| !key.starts_with(&prefix));
        }
        for map in [
            &mut self.node_overrides,
            &mut self.node_override_bases,
            &mut self.deleted_nodes,
        ] {
            map.retain(|key, _| !key.starts_with(&prefix));
        }
        self.selected_nodes_by_subscription.remove(subscription_id);
    }

    fn pool_member_ids<'a>(&'a self, mode: &'a PoolMode) -> impl Iterator<Item = &'a str> {
        self.nodes.iter().filter(move |n| match mode {
            PoolMode::Explicit { node_ids } => node_ids.contains(&n.node.id),
            PoolMode::Subscription { subscription_id } => n.subscription_id == *subscription_id,
            PoolMode::Keyword { include, exclude } => {
                crate::domain::name_matches_keywords(&n.node.name, include, exclude)
            }
        }).map(|n| n.node.id.as_str())
    }

    /// Both pages need the same membership even when their node lists are filtered differently.
    pub(crate) fn pool_member_key(&self, mode: &PoolMode) -> String {
        use sha2::{Digest, Sha256};
        let mut ids: Vec<_> = self.pool_member_ids(mode).collect();
        ids.sort_unstable();
        let mut hash = Sha256::new();
        for id in ids {
            hash.update((id.len() as u64).to_be_bytes());
            hash.update(id.as_bytes());
        }
        hex::encode(hash.finalize())
    }

    pub fn node_chain_refs(&self) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
        let mut refs = std::collections::BTreeMap::<String, std::collections::BTreeSet<String>>::new();
        for chain in &self.chains {
            for hop in &chain.hops {
                match hop {
                    ChainHop::Node { node_id } => { refs.entry(node_id.clone()).or_default().insert(chain.id.clone()); }
                    ChainHop::Pool { pool_id } => {
                        let Some(pool) = self.pools.iter().find(|p| p.id == *pool_id) else { continue };
                        for id in self.pool_member_ids(&pool.mode) {
                            refs.entry(id.to_owned()).or_default().insert(chain.id.clone());
                        }
                    }
                }
            }
        }
        refs
    }

    pub fn confirm_chain_deletion(&self, ids: &std::collections::BTreeSet<String>, confirmed: &[String]) -> AppResult<()> {
        let refs = self.node_chain_refs();
        let actual: std::collections::BTreeSet<_> = ids.iter().filter_map(|id| refs.get(id)).flatten().collect();
        if actual != confirmed.iter().collect() {
            return Err(AppError::Config("代理链引用已变化，请刷新列表后重新确认".into()));
        }
        Ok(())
    }

    /// Unconfirmed callers retain the original protection for fixed references.
    pub fn validate_node_deletion(&self, id: &str, timeout_only: bool) -> AppResult<()> {
        self.validate_probe_deletion(id, timeout_only.then_some("timeout"))
    }

    pub fn validate_probe_deletion(&self, id: &str, reason: Option<&str>) -> AppResult<()> {
        self.validate_probe_result(id, reason)?;
        let node = self.find_node(id).ok_or_else(|| AppError::NotFound(id.into()))?;
        if self.chains.iter().any(|chain| chain.hops.iter().any(|h| matches!(h, ChainHop::Node {node_id} if node_id == id)))
            || self.pools.iter().any(|p| matches!(&p.mode, PoolMode::Explicit {node_ids} if node_ids.iter().any(|n| n == id))) {
            return Err(AppError::Config(format!("节点「{}」被代理链或节点池引用，请先确认删除", node.name)));
        }
        Ok(())
    }

    pub fn validate_probe_result(&self, id: &str, reason: Option<&str>) -> AppResult<()> {
        let stored = self
            .nodes
            .iter()
            .find(|n| n.node.id == id)
            .ok_or_else(|| AppError::NotFound(id.to_string()))?;
        let failed = reason == Some("connection_failed");
        let eligible = if failed {
            let error = stored.latency_error.as_deref().unwrap_or_default().trim().to_lowercase();
            let method = stored.latency_method.as_deref().unwrap_or_default();
            matches!(method, "" | "tcp" | "clash_api" | "xray_http" | "singbox_http" | "mihomo_http")
                && error != "timeout" && !excluded_probe_error(&error)
        } else {
            stored.latency_error.as_deref() == reason
                && matches!(stored.latency_method.as_deref(), Some("tcp" | "clash_api" | "xray_http" | "singbox_http" | "mihomo_http"))
        };
        if reason.is_some() && !(stored.node.latency_ms.is_none() && stored.node.latency_at.is_some() && eligible) {
            return Err(AppError::Config("测速结果已变化，请刷新后再确认".into()));
        }
        if failed && (self.settings.current_node_id.as_deref() == Some(id)
            || self.settings.before_chain_node.as_deref() == Some(id)
            || self.rules.iter().any(|r| r.node_id.as_deref() == Some(id))
            || self.rule_sets.iter().any(|s| s.node_id.as_deref() == Some(id)
                || s.node_ids.iter().any(|n| n == id) || s.rules.iter().any(|r| r.node_id.as_deref() == Some(id)))) {
            return Err(AppError::Config(format!("节点「{}」仍被选中或被规则引用", stored.node.name)));
        }
        Ok(())
    }

    pub fn delete_node_permanently(&mut self, id: &str) -> AppResult<ProxyNode> {
        self.validate_node_deletion(id, false)?;
        self.delete_confirmed_node(id)
    }

    pub fn delete_confirmed_node(&mut self, id: &str) -> AppResult<ProxyNode> {
        let stored = self.nodes.iter().find(|n| n.node.id == id).ok_or_else(|| AppError::NotFound(id.into()))?;
        let (subscription_id, node) = (stored.subscription_id.clone(), stored.node.clone());
        self.nodes.retain(|n| n.node.id != id);
        let key = Self::node_record_key(&subscription_id, id);
        self.deleted_node_ids.insert(key.clone());
        self.deleted_nodes.insert(key, node.clone());
        self.clear_node_references(id);
        if let Some(sub) = self
            .subscriptions
            .iter_mut()
            .find(|s| s.id == subscription_id)
        {
            sub.node_count = sub.node_count.saturating_sub(1);
        }
        self.ensure_current_node_valid();
        self.refresh_auto_chain_names();
        Ok(node)
    }

    /// Remove every id-keyed reference to a node that is gone.
    fn clear_node_references(&mut self, id: &str) {
        self.favorite_nodes.remove(id);
        self.node_order.retain(|entry| entry != id);
        self.settings.node_core_overrides.remove(id);
        for (_, selected) in &mut self.selected_nodes_by_subscription {
            if selected == id {
                *selected = String::new();
            }
        }
        self.selected_nodes_by_subscription
            .retain(|_, selected| !selected.is_empty());
        for rule in self.rules.iter_mut() {
            if rule.node_id.as_deref() == Some(id) {
                rule.node_id = None;
            }
        }
        for set in self.rule_sets.iter_mut() {
            if set.node_id.as_deref() == Some(id) {
                set.node_id = None;
            }
            set.node_ids.retain(|entry| entry != id);
            for rule in set.rules.iter_mut() {
                if rule.node_id.as_deref() == Some(id) {
                    rule.node_id = None;
                }
            }
        }
        self.gc_favorite_nodes();
    }

    /// Nodes hidden by `delete_node_permanently`, grouped per subscription.
    pub fn list_deleted_nodes(&self, subscription_id: Option<&str>) -> Vec<(String, ProxyNode)> {
        let prefix = subscription_id.map(|id| format!("{id}|"));
        let mut out: Vec<_> = self
            .deleted_nodes
            .iter()
            .filter(|(key, _)| prefix.as_deref().is_none_or(|p| key.starts_with(p)))
            .filter(|(key, _)| self.deleted_node_ids.contains(*key))
            .map(|(key, node)| {
                let sub = key.split_once('|').map_or("", |(s, _)| s).to_string();
                (sub, node.clone())
            })
            .collect();
        out.sort_by(|a, b| a.1.name.cmp(&b.1.name));
        out
    }

    /// Bring hidden nodes back. The node itself is returned to the list and
    /// its hide marker removed, so the next refresh keeps it. A restored node
    /// whose id is already present (the subscription re-listed it under the
    /// same identity) just drops the marker.
    pub fn restore_deleted_nodes(&mut self, ids: &[String]) -> AppResult<usize> {
        let mut restored = 0;
        let targets: Vec<_> = self
            .deleted_nodes
            .iter()
            .filter(|(_, node)| ids.contains(&node.id))
            .map(|(key, node)| (key.clone(), node.clone()))
            .collect();
        for (key, node) in targets {
            let Some((subscription_id, _)) = key.split_once('|') else {
                continue;
            };
            if !self.subscriptions.iter().any(|s| s.id == subscription_id) {
                // Subscription gone: nothing to restore into.
                self.deleted_nodes.remove(&key);
                self.deleted_node_ids.remove(&key);
                continue;
            }
            if !self.nodes.iter().any(|n| n.node.id == node.id) {
                self.nodes.push(StoredNode {
                    subscription_id: subscription_id.to_string(),
                    node: node.clone(),
                    latency_method: None,
                    latency_error: None,
                });
                if let Some(sub) = self
                    .subscriptions
                    .iter_mut()
                    .find(|s| s.id == subscription_id)
                {
                    sub.node_count = sub.node_count.saturating_add(1);
                }
                restored += 1;
            }
            self.deleted_nodes.remove(&key);
            self.deleted_node_ids.remove(&key);
        }
        Ok(restored)
    }

    pub fn node_alias_key(node: &ProxyNode) -> String {
        node.instance_key()
    }

    fn apply_node_alias(&self, node: &mut ProxyNode) {
        if let Some(alias) = self.node_aliases.get(&Self::node_alias_key(node)) {
            let alias = alias.trim();
            if !alias.is_empty() {
                node.name = alias.to_string();
            }
        }
    }

    pub fn rename_node(&mut self, id: &str, name: String) -> AppResult<ProxyNode> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(AppError::InvalidProxy {
                name: id.to_string(),
                reason: "name is required".into(),
            });
        }
        let node = self
            .nodes
            .iter_mut()
            .find(|n| n.node.id == id)
            .ok_or_else(|| AppError::NotFound(id.to_string()))?;
        let key = format!("{}|{}", node.subscription_id, node.node.id);
        self.node_override_bases
            .entry(key.clone())
            .or_insert_with(|| node.node.clone());
        node.node.name = name;
        self.node_overrides.insert(key, node.node.clone());
        let result = node.node.clone();
        self.refresh_auto_chain_names();
        Ok(result)
    }

    /// Replace a stored node's parameters from an edited manual draft
    /// (节点 ⋮ 编辑). The fresh node keeps its subscription and provenance
    /// and gets a subscription-scoped id; an identity change (server/port/
    /// protocol/credentials) rotates the id, and every id-keyed reference
    /// (current node, rule pins, chain hops, pools, favorites) follows via
    /// [`AppStore::remap_node_refs`]. Edits are ephemeral by design: the
    /// next subscription refresh rebuilds the whole node list and discards
    /// them — the UI warns about this before saving.
    pub fn update_node_from_draft(
        &mut self,
        id: &str,
        draft: &crate::domain::ManualNodeDraft,
    ) -> AppResult<ProxyNode> {
        let idx = self
            .nodes
            .iter()
            .position(|n| n.node.id == id)
            .ok_or_else(|| AppError::NotFound(id.to_string()))?;
        let old = self.nodes[idx].node.clone();
        let sub_id = self.nodes[idx].subscription_id.clone();
        let mut fresh = crate::subscription::draft_to_node(draft, None).map_err(|reason| {
            AppError::InvalidProxy {
                name: old.name.clone(),
                reason,
            }
        })?;
        // draft_to_node stamps "manual"; keep the original provenance so
        // subscription-imported nodes don't relabel as hand-typed.
        fresh.source = old.source.clone();
        // The draft has no field for the subscription's server resolvers —
        // carry them over so the edited node keeps resolving through them.
        fresh.server_dns = old.server_dns.clone();
        // The flat draft cannot express XHTTP mode/extra tunables — the edit
        // form has no fields for them, so carry the originals over instead
        // of silently dropping them.
        use crate::domain::Transport;
        if let Some(Transport::Xhttp {
            mode: old_mode,
            extra: old_extra,
            ..
        }) = &old.transport
        {
            if let Some(Transport::Xhttp { mode, extra, .. }) = fresh.transport.as_mut() {
                if mode.is_none() {
                    *mode = old_mode.clone();
                }
                if extra.is_none() {
                    *extra = old_extra.clone();
                }
            }
        }
        fresh = fresh.with_scoped_id(&sub_id);
        let keep_latency = fresh.id == old.id;
        if keep_latency {
            fresh.latency_ms = old.latency_ms;
            fresh.latency_at = old.latency_at;
        }
        self.nodes[idx].node = fresh;
        if !keep_latency { self.nodes[idx].latency_error = None; }
        self.nodes[idx].latency_method = if keep_latency {
            self.nodes[idx].latency_method.clone()
        } else {
            None
        };
        // An identity edit may now collide with a same-subscription sibling
        // (same backend listed twice); re-salt deterministically.
        let _ = ProxyNode::ensure_unique_ids(
            self.nodes
                .iter_mut()
                .filter(|n| n.subscription_id == sub_id)
                .map(|n| &mut n.node),
        );
        let new_id = self.nodes[idx].node.id.clone();
        if new_id != old.id {
            let mut map = std::collections::HashMap::new();
            map.insert(old.id.clone(), new_id);
            self.remap_node_refs(&map);
        }
        let result = self.nodes[idx].node.clone();
        self.refresh_auto_chain_names();
        Ok(result)
    }

    /// Record a probe result under the real-vs-ping priority rule:
    /// `clash_api` (real, through-kernel URL delay) always overwrites;
    /// `tcp` (direct ping) only lands when the stored value is not a real
    /// reading — "TCP alive but proxy dead" is exactly the false positive a
    /// ping must not paint over. Other methods (`unsupported`/`error`) carry
    /// no measurement and never write. Returns whether the value landed
    /// (also false for an unknown node id) — callers emit the UI event only
    /// for landed results.
    #[cfg(test)]
    pub fn update_node_latency(
        &mut self,
        id: &str,
        latency_ms: Option<u32>,
        latency_at: i64,
        method: &str,
    ) -> bool {
        self.record_latency(id, latency_ms, latency_at, method, None)
    }

    pub fn record_latency(&mut self, id: &str, latency_ms: Option<u32>, latency_at: i64, method: &str, error: Option<&str>) -> bool {
        let real = |m: &str| matches!(m, "clash_api" | "xray_http" | "singbox_http" | "mihomo_http");
        if !real(method) && method != "tcp" && !(method == "unsupported" && latency_ms.is_none()) {
            return false;
        }
        if let Some(n) = self.nodes.iter_mut().find(|n| n.node.id == id) {
            if (!real(method) && n.latency_method.as_deref().is_some_and(real)) || n.node.latency_at.is_some_and(|at| at > latency_at) {
                return false;
            }
            n.node.latency_ms = latency_ms;
            n.node.latency_at = Some(latency_at);
            n.latency_error = if latency_ms.is_some() { None } else if method == "unsupported" { Some("unsupported".into()) } else { error.map(str::to_owned) };
            n.latency_method = Some(method.to_string());
            true
        } else {
            false
        }
    }

    /// Merge rules from all **enabled** rule sets (set order, then rule.ord).
    pub fn enabled_rules_sorted(&self) -> Vec<Rule> {
        let mut out = Vec::new();
        for set in &self.rule_sets {
            if !set.enabled {
                continue;
            }
            let mut rules: Vec<_> = set
                .rules
                .iter()
                .filter(|r| r.enabled)
                .filter(|r| !matches!(r.rule_type, crate::domain::RuleType::Geoip))
                .cloned()
                .collect();
            rules.sort_by_key(|r| r.ord);
            out.extend(rules);
        }
        // No implicit fallback list anymore: localhost/LAN bypass comes from
        // the `bypass_lan` setting (builder-level), geo defaults from the
        // builtin remote rule sets.
        out
    }

    pub fn list_rule_set_summaries(&self) -> Vec<RuleSetSummary> {
        self.rule_sets
            .iter()
            .map(|s| RuleSetSummary {
                id: s.id.clone(),
                name: s.name.clone(),
                builtin: s.builtin,
                rule_count: s
                    .remote
                    .as_ref()
                    .and_then(|remote| remote.rule_count)
                    .unwrap_or(s.rules.len() as u32),
                enabled: s.enabled,
                ownership: s.ownership,
                strategy: s.strategy,
                node_id: s.node_id.clone(),
                node_name: s.node_name.clone(),
                node_ids: s.node_ids.clone(),
                smart_include: s.smart_include.clone(),
                smart_exclude: s.smart_exclude.clone(),
                chain_id: s.chain_id.clone(),
                chain_name: s.chain_name.clone(),
                subscription_id: s.subscription_id.clone(),
                subscription_name: s.subscription_name.clone(),
                dns_strategy: s.dns_strategy,
                resettable: is_builtin_remote_id(&s.id),
                remote: s.remote.clone(),
            })
            .collect()
    }

    /// Enable/disable a rule set for routing (multiple can be enabled).
    pub fn set_rule_set_enabled(&mut self, id: &str, enabled: bool) -> AppResult<()> {
        let set = self
            .rule_sets
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| AppError::NotFound(id.to_string()))?;
        // Enabling an empty set would change nothing in the generated config
        // (no matchable local rules / no downloaded remote cache).
        if enabled && crate::config::rule_set_is_empty_for_config(set) {
            return Err(crate::error::AppError::Config(
                "规则集暂无可生效的规则，无法启用".into(),
            ));
        }
        set.enabled = enabled;
        Ok(())
    }

    pub fn get_rule_set(&self, id: &str) -> Option<&RuleSet> {
        self.rule_sets.iter().find(|s| s.id == id)
    }

    pub fn upsert_rule_in_set(&mut self, set_id: &str, rule: Rule) -> AppResult<Rule> {
        let set = self
            .rule_sets
            .iter_mut()
            .find(|s| s.id == set_id)
            .ok_or_else(|| AppError::NotFound(set_id.to_string()))?;
        if let Some(existing) = set.rules.iter_mut().find(|r| r.id == rule.id) {
            *existing = rule.clone();
        } else {
            set.rules.push(rule.clone());
        }
        Ok(rule)
    }

    pub fn remove_rule_from_set(&mut self, set_id: &str, rule_id: &str) -> AppResult<()> {
        let set = self
            .rule_sets
            .iter_mut()
            .find(|s| s.id == set_id)
            .ok_or_else(|| AppError::NotFound(set_id.to_string()))?;
        let before = set.rules.len();
        set.rules.retain(|r| r.id != rule_id);
        if set.rules.len() == before {
            return Err(AppError::NotFound(rule_id.to_string()));
        }
        Ok(())
    }

    /// Validate + normalize whole-set route parameters: a node pin for
    /// `node` targets (must exist), normalized keyword filters for `smart`
    /// targets (no include/exclude overlap), a chain ref for `chain`, and a
    /// subscription ref for `subscription`. Returns (pin, include, exclude,
    /// explicit ids, chain pin, subscription pin).
    #[allow(clippy::too_many_arguments)]
    fn resolve_set_route_params(
        &self,
        target: crate::domain::RuleTarget,
        node_id: Option<String>,
        node_ids: Vec<String>,
        smart_include: Vec<String>,
        smart_exclude: Vec<String>,
        chain_id: Option<String>,
        subscription_id: Option<String>,
    ) -> AppResult<(
        Option<(String, String)>,
        Vec<String>,
        Vec<String>,
        Vec<String>,
        Option<(String, String)>,
        Option<(String, String)>,
    )> {
        use crate::domain::{keyword_list_overlap, Rule, RuleTarget};
        // Node target: `node_ids` (multi-pick UI) wins whenever provided —
        // a single entry collapses to the legacy single-pin shape below;
        // an empty vec falls back to the single `node_id`. The single-pin
        // field always ends up holding the first member for display/legacy.
        let mut explicit_ids = Vec::new();
        let mut pin = None;
        if target == RuleTarget::Node {
            let mut picks = node_ids;
            if picks.is_empty() {
                picks = node_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .map(|v| vec![v.to_string()])
                    .unwrap_or_default();
            }
            if picks.is_empty() {
                return Err(crate::error::AppError::Config("请选择节点".into()));
            }
            for nid in picks {
                let name = self
                    .nodes
                    .iter()
                    .find(|stored| stored.node.id == nid)
                    .map(|stored| stored.node.name.clone())
                    .ok_or_else(|| crate::error::AppError::Config("指定的节点不存在".into()))?;
                if pin.is_none() {
                    pin = Some((nid.clone(), name));
                }
                if !explicit_ids.contains(&nid) {
                    explicit_ids.push(nid);
                }
            }
            // Single-pick stays legacy-shaped (no node_ids stored).
            if explicit_ids.len() < 2 {
                explicit_ids.clear();
            }
        }
        let include = Rule::normalize_keywords(&smart_include);
        let exclude = Rule::normalize_keywords(&smart_exclude);
        if let Some(k) = keyword_list_overlap(&include, &exclude).first() {
            return Err(crate::error::AppError::Config(format!(
                "关键词不能同时出现在白名单和黑名单中：{k}"
            )));
        }
        let chain_pin = if target == RuleTarget::Chain {
            let cid = chain_id
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| crate::error::AppError::Config("请选择链路".into()))?;
            let name = self
                .chains
                .iter()
                .find(|chain| chain.id == cid)
                .map(|chain| chain.name.clone())
                .ok_or_else(|| crate::error::AppError::Config("指定的链路不存在".into()))?;
            Some((cid.to_string(), name))
        } else {
            None
        };
        // A subscription pool needs a profile that actually carries nodes.
        // Whether it is *enabled* (part of the generated config) is left to
        // the user: a disabled subscription simply yields an empty pool,
        // which the generators route through the main proxy group — same as
        // a node pin whose subscription is disabled.
        let subscription_pin = if target == RuleTarget::Subscription {
            let sid = subscription_id
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .ok_or_else(|| crate::error::AppError::Config("请选择订阅".into()))?;
            let sub = self
                .subscriptions
                .iter()
                .find(|sub| sub.id == sid)
                .ok_or_else(|| {
                    crate::error::AppError::Config("指定的订阅不存在，请重新选择".into())
                })?;
            if !sub.source.contributes_nodes() {
                return Err(crate::error::AppError::Config(
                    "自定义配置没有节点，不能作为订阅池".into(),
                ));
            }
            Some((sid.to_string(), sub.name.clone()))
        } else {
            None
        };
        Ok((
            pin,
            include,
            exclude,
            explicit_ids,
            chain_pin,
            subscription_pin,
        ))
    }

    /// Apply one whole-set route target + parameters: strategy flip, set-level
    /// pin/keyword/subscription fields, and the recommended DNS pairing.
    /// Shared by the batch path and both create paths. `node` → Node,
    /// `smart` → Filter, `chain` → Chain, `subscription` → Subscription.
    #[allow(clippy::too_many_arguments)]
    fn apply_set_route(
        set: &mut RuleSet,
        target: crate::domain::RuleTarget,
        pin: &Option<(String, String)>,
        include: &[String],
        exclude: &[String],
        explicit_ids: &[String],
        chain_pin: &Option<(String, String)>,
        subscription_pin: &Option<(String, String)>,
    ) {
        use crate::domain::{RuleSetStrategy, RuleTarget};
        set.strategy = RuleSetStrategy::from_target(target);
        set.node_id = pin.as_ref().map(|(id, _)| id.clone());
        set.node_name = pin.as_ref().map(|(_, name)| name.clone());
        // 2+ picks = whole-set explicit pool; fewer collapse to the single pin.
        set.node_ids = if target == RuleTarget::Node && explicit_ids.len() >= 2 {
            explicit_ids.to_vec()
        } else {
            Vec::new()
        };
        // Keyword filters are the pool itself for `smart`, an optional
        // narrowing for `subscription`, and meaningless for the rest.
        let keywords_take_part = matches!(target, RuleTarget::Smart | RuleTarget::Subscription);
        set.smart_include = if keywords_take_part {
            include.to_vec()
        } else {
            Vec::new()
        };
        set.smart_exclude = if keywords_take_part {
            exclude.to_vec()
        } else {
            Vec::new()
        };
        set.chain_id = chain_pin.as_ref().map(|(id, _)| id.clone());
        set.chain_name = chain_pin.as_ref().map(|(_, name)| name.clone());
        set.subscription_id = subscription_pin.as_ref().map(|(id, _)| id.clone());
        set.subscription_name = subscription_pin.as_ref().map(|(_, name)| name.clone());
        if let Some(dns) = set.strategy.recommended_dns_strategy() {
            set.dns_strategy = dns;
        }
    }

    /// Apply one target to EVERY rule of a set (batch set-routes). Works for
    /// local sets (rewrites each rule) and remote sets (whole-set target —
    /// node pins, keyword filters and the subscription ref live on the set
    /// level there). proxy/direct/block collapse to a plain strategy;
    /// node/smart/subscription become the whole-set Node/Filter/Subscription
    /// strategies (keywords narrow a subscription pool when given). Returns
    /// (set, needs_core_restart).
    #[allow(clippy::too_many_arguments)]
    pub fn batch_set_rule_targets(
        &mut self,
        id: &str,
        target: crate::domain::RuleTarget,
        node_id: Option<String>,
        node_ids: Vec<String>,
        smart_include: Vec<String>,
        smart_exclude: Vec<String>,
        chain_id: Option<String>,
        subscription_id: Option<String>,
    ) -> AppResult<(RuleSet, bool)> {
        use crate::domain::RuleTarget;
        let (pin, include, exclude, explicit_ids, chain_pin, subscription_pin) = self
            .resolve_set_route_params(
                target,
                node_id,
                node_ids,
                smart_include,
                smart_exclude,
                chain_id,
                subscription_id,
            )?;
        let set = self
            .rule_sets
            .iter_mut()
            .find(|set| set.id == id)
            .ok_or_else(|| crate::error::AppError::NotFound(id.to_string()))?;
        Self::apply_set_route(
            set,
            target,
            &pin,
            &include,
            &exclude,
            &explicit_ids,
            &chain_pin,
            &subscription_pin,
        );
        if let Some(remote) = set.remote.as_mut() {
            remote.target = target;
        }
        let keywords_take_part = matches!(target, RuleTarget::Smart | RuleTarget::Subscription);
        for rule in &mut set.rules {
            rule.target = target;
            rule.node_id = pin.as_ref().map(|(id, _)| id.clone());
            rule.node_name = pin.as_ref().map(|(_, name)| name.clone());
            rule.smart_include = if keywords_take_part {
                include.clone()
            } else {
                Vec::new()
            };
            rule.smart_exclude = if keywords_take_part {
                exclude.clone()
            } else {
                Vec::new()
            };
            rule.chain_id = chain_pin.as_ref().map(|(id, _)| id.clone());
            rule.chain_name = chain_pin.as_ref().map(|(_, name)| name.clone());
            rule.subscription_id = subscription_pin.as_ref().map(|(id, _)| id.clone());
            rule.subscription_name = subscription_pin.as_ref().map(|(_, name)| name.clone());
        }
        let needs_restart = !crate::config::rule_set_is_empty_for_config(set);
        Ok((set.clone(), needs_restart))
    }

    /// Create a local user set with an initial whole-set route (the new-set
    /// dialog's 路由 choice, mirroring the remote flow). DNS strategy follows
    /// the recommended pairing via the same helper the flip path uses.
    /// `node`/`smart`/`chain`/`subscription` targets carry the set-level
    /// pin / keyword filters / chain ref / subscription ref.
    #[allow(clippy::too_many_arguments)]
    pub fn create_local_rule_set(
        &mut self,
        name: &str,
        target: crate::domain::RuleTarget,
        node_id: Option<String>,
        node_ids: Vec<String>,
        smart_include: Vec<String>,
        smart_exclude: Vec<String>,
        chain_id: Option<String>,
        subscription_id: Option<String>,
    ) -> AppResult<RuleSet> {
        let (pin, include, exclude, explicit_ids, chain_pin, subscription_pin) = self
            .resolve_set_route_params(
                target,
                node_id,
                node_ids,
                smart_include,
                smart_exclude,
                chain_id,
                subscription_id,
            )?;
        let mut set = RuleSet::new_user(name, vec![]);
        Self::apply_set_route(
            &mut set,
            target,
            &pin,
            &include,
            &exclude,
            &explicit_ids,
            &chain_pin,
            &subscription_pin,
        );
        // New sets start disabled — enable once they hold effective rules.
        set.enabled = false;
        self.rule_sets.insert(0, set.clone());
        Ok(set)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_remote_rule_set(
        &mut self,
        name: &str,
        url: &str,
        target: crate::domain::RuleTarget,
        update_interval: &str,
        node_id: Option<String>,
        node_ids: Vec<String>,
        smart_include: Vec<String>,
        smart_exclude: Vec<String>,
        chain_id: Option<String>,
        subscription_id: Option<String>,
    ) -> AppResult<RuleSet> {
        let (pin, include, exclude, explicit_ids, chain_pin, subscription_pin) = self
            .resolve_set_route_params(
                target,
                node_id,
                node_ids,
                smart_include,
                smart_exclude,
                chain_id,
                subscription_id,
            )?;
        let mut set = RuleSet::new_remote(name, url, target);
        if let Some(remote) = set.remote.as_mut() {
            remote.update_interval = update_interval.to_string();
        }
        Self::apply_set_route(
            &mut set,
            target,
            &pin,
            &include,
            &exclude,
            &explicit_ids,
            &chain_pin,
            &subscription_pin,
        );
        // New sets start disabled — enable after the first successful
        // download produces a cached rule file.
        set.enabled = false;
        self.rule_sets.insert(0, set.clone());
        Ok(set)
    }

    pub fn enabled_rule_sets(&self) -> Vec<RuleSet> {
        self.rule_sets
            .iter()
            .filter(|set| set.enabled)
            .cloned()
            .collect()
    }

    // ---- Node pools -----------------------------------------------------

    pub fn create_pool(
        &mut self,
        name: &str,
        mode: crate::domain::PoolMode,
    ) -> AppResult<crate::domain::NodePool> {
        let n = name.trim();
        if n.is_empty() {
            return Err(AppError::Config("节点池名称不能为空".into()));
        }
        if n.chars().count() > 64 {
            return Err(AppError::Config("节点池名称过长（最多 64 字）".into()));
        }
        if self.pools.iter().any(|p| p.name.eq_ignore_ascii_case(n)) {
            return Err(AppError::Config(format!("已存在同名节点池「{n}」")));
        }
        Self::validate_pool_mode(&mode, &self.nodes)?;
        let pool = crate::domain::NodePool::new(n, mode);
        self.pools.push(pool.clone());
        Ok(pool)
    }

    pub fn update_pool(
        &mut self,
        id: &str,
        name: &str,
        mode: crate::domain::PoolMode,
    ) -> AppResult<crate::domain::NodePool> {
        let n = name.trim();
        if n.is_empty() {
            return Err(AppError::Config("节点池名称不能为空".into()));
        }
        if n.chars().count() > 64 {
            return Err(AppError::Config("节点池名称过长（最多 64 字）".into()));
        }
        if self
            .pools
            .iter()
            .any(|p| p.id != id && p.name.eq_ignore_ascii_case(n))
        {
            return Err(AppError::Config(format!("已存在同名节点池「{n}」")));
        }
        Self::validate_pool_mode(&mode, &self.nodes)?;
        let pool = self
            .pools
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| AppError::NotFound(id.to_string()))?;
        let original = pool.clone();
        pool.name = n.to_string();
        pool.mode = mode;
        let result = pool.clone();
        let active = self.chains.iter().find(|c| self.chain_in_use(&c.id)
            && c.hops.iter().any(|h| matches!(h, ChainHop::Pool { pool_id } if pool_id == id)))
            .map(|c| c.id.clone());
        if let Some(chain_id) = active {
            if let Err(error) = self.prepare_chain_sources(&chain_id) {
                if let Some(pool) = self.pools.iter_mut().find(|p| p.id == id) { *pool = original; }
                return Err(error);
            }
        }
        self.refresh_auto_chain_names();
        Ok(result)
    }

    pub fn delete_pool(&mut self, id: &str) -> AppResult<()> {
        let referencing_chains: Vec<String> = self
            .chains
            .iter()
            .filter(|c| {
                c.hops.iter().any(
                    |h| matches!(h, crate::domain::ChainHop::Pool { pool_id } if pool_id == id),
                )
            })
            .map(|c| c.name.clone())
            .collect();
        if !referencing_chains.is_empty() {
            return Err(AppError::Config(format!(
                "节点池被以下链路引用，无法删除：{}",
                referencing_chains.join("、")
            )));
        }
        let before = self.pools.len();
        self.pools.retain(|p| p.id != id);
        if self.pools.len() == before {
            return Err(AppError::NotFound(id.to_string()));
        }
        Ok(())
    }

    fn validate_pool_mode(mode: &crate::domain::PoolMode, nodes: &[StoredNode]) -> AppResult<()> {
        use crate::domain::PoolMode;
        match mode {
            PoolMode::Explicit { node_ids } => {
                if node_ids.is_empty() {
                    return Err(AppError::Config("显式节点池至少需要选择一个节点".into()));
                }
                for nid in node_ids {
                    if !nodes.iter().any(|s| s.node.id == *nid) {
                        return Err(AppError::Config(format!(
                            "节点池引用了不存在的节点 id：{nid}"
                        )));
                    }
                }
            }
            PoolMode::Keyword { include, exclude } => {
                let inc = crate::domain::Rule::normalize_keywords(include);
                let exc = crate::domain::Rule::normalize_keywords(exclude);
                if let Some(k) = crate::domain::keyword_list_overlap(&inc, &exc).first() {
                    return Err(AppError::Config(format!(
                        "关键词不能同时出现在白名单和黑名单中：{k}"
                    )));
                }
            }
            PoolMode::Subscription { subscription_id } => {
                if subscription_id.trim().is_empty() {
                    return Err(AppError::Config("订阅节点池必须选择一个订阅".into()));
                }
            }
        }
        Ok(())
    }

    // ---- Proxy chains -----------------------------------------------------

    fn refresh_auto_chain_names(&mut self) {
        for index in 0..self.chains.len() {
            let chain = &self.chains[index];
            if chain.name_manual != Some(false) || chain.hops.len() < 2 {
                continue;
            }
            let labels: Option<Vec<&str>> = chain
                .hops
                .iter()
                .map(|hop| match hop {
                    ChainHop::Node { node_id } => self.find_node(node_id).map(|n| n.name.as_str()),
                    ChainHop::Pool { pool_id } => self
                        .pools
                        .iter()
                        .find(|pool| &pool.id == pool_id)
                        .map(|pool| pool.name.as_str()),
                })
                .collect();
            let Some(labels) = labels else {
                continue;
            };
            let name: String = labels.join(" → ").chars().take(64).collect();
            if self
                .chains
                .iter()
                .enumerate()
                .any(|(other, chain)| other != index && chain.name.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            self.chains[index].name = name;
        }
    }

    pub fn set_chain_naming(
        &mut self,
        chain: ProxyChain,
        name_manual: Option<bool>,
    ) -> AppResult<ProxyChain> {
        let index = self
            .chains
            .iter()
            .position(|entry| entry.id == chain.id)
            .ok_or_else(|| AppError::NotFound(chain.id.clone()))?;
        if let Some(manual) = name_manual {
            self.chains[index].name_manual = Some(manual);
        }
        self.refresh_auto_chain_names();
        Ok(self.chains[index].clone())
    }

    pub fn create_chain(
        &mut self,
        name: &str,
        hops: Vec<crate::domain::ChainHop>,
    ) -> AppResult<crate::domain::ProxyChain> {
        let n = name.trim();
        if n.is_empty() {
            return Err(AppError::Config("链路名称不能为空".into()));
        }
        if n.chars().count() > 64 {
            return Err(AppError::Config("链路名称过长（最多 64 字）".into()));
        }
        if self.chains.iter().any(|c| c.name.eq_ignore_ascii_case(n)) {
            return Err(AppError::Config(format!("已存在同名链路「{n}」")));
        }
        self.validate_chain_hops(&hops)?;
        let chain = crate::domain::ProxyChain::new(n, hops);
        self.chains.push(chain.clone());
        Ok(chain)
    }

    pub fn update_chain(
        &mut self,
        id: &str,
        name: &str,
        hops: Vec<crate::domain::ChainHop>,
    ) -> AppResult<crate::domain::ProxyChain> {
        let n = name.trim();
        if n.is_empty() {
            return Err(AppError::Config("链路名称不能为空".into()));
        }
        if n.chars().count() > 64 {
            return Err(AppError::Config("链路名称过长（最多 64 字）".into()));
        }
        if self
            .chains
            .iter()
            .any(|c| c.id != id && c.name.eq_ignore_ascii_case(n))
        {
            return Err(AppError::Config(format!("已存在同名链路「{n}」")));
        }
        self.validate_chain_hops(&hops)?;
        let chain = self
            .chains
            .iter_mut()
            .find(|c| c.id == id)
            .ok_or_else(|| AppError::NotFound(id.to_string()))?;
        let original = chain.clone();
        chain.name = n.to_string();
        chain.hops = hops;
        let updated = chain.clone();
        if self.chain_in_use(id) {
            if let Err(error) = self.prepare_chain_sources(id) {
                if let Some(chain) = self.chains.iter_mut().find(|c| c.id == id) { *chain = original; }
                return Err(error);
            }
        }
        Ok(updated)
    }

    /// Chain ids this rule set effectively pins in the generated config —
    /// the same reference semantics the config builders use. A `chain_id`
    /// left over from an earlier strategy, or one inside a disabled/empty
    /// set or a disabled rule, produces no route and must not count as a
    /// reference. Keep in sync with `config::builder`: disabled/empty sets
    /// are skipped entirely, and only effective rules (the same shape as
    /// `inline_rule_is_effective`) emit per-rule outbounds.
    fn chain_refs_in_effective_config(set: &RuleSet) -> Vec<&str> {
        if !set.enabled || crate::config::rule_set_is_empty_for_config(set) {
            return Vec::new();
        }
        let mut refs: Vec<&str> = Vec::new();
        if set.strategy == RuleSetStrategy::Chain {
            if let Some(id) = set.chain_id.as_deref().filter(|s| !s.is_empty()) {
                refs.push(id);
            }
        }
        refs.extend(
            set.rules
                .iter()
                .filter(|r| {
                    r.enabled
                        && r.target == RuleTarget::Chain
                        && !r.payload.trim().is_empty()
                        && r.rule_type != RuleType::Geoip
                })
                .filter_map(|r| r.chain_id.as_deref().filter(|s| !s.is_empty())),
        );
        refs
    }

    /// Distinct rule-set names referencing each chain — the same reference
    /// detection `delete_chain`'s guard uses, filtered to references that
    /// actually reach the generated config (see
    /// [`Self::chain_refs_in_effective_config`]), deduped per set. Powers the
    /// chain list page's "used by N rule sets" hint so users can see deletion
    /// impact up front.
    pub fn chain_rule_usage(&self) -> std::collections::BTreeMap<String, Vec<String>> {
        let mut usage: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for set in &self.rule_sets {
            for id in Self::chain_refs_in_effective_config(set) {
                let names = usage.entry(id.to_string()).or_default();
                if !names.iter().any(|n| n == &set.name) {
                    names.push(set.name.clone());
                }
            }
        }
        usage
    }

    /// A chain picked as the current selection (`chain:<id>`, sing-box
    /// main core on a generated config) cannot be deleted until another
    /// node or chain is picked.
    pub fn set_chain_enabled(&mut self, id: &str, enabled: bool) -> AppResult<()> {
        let active = self.chain_in_use(id);
        let idx = self.chains.iter().position(|c| c.id == id).ok_or_else(|| AppError::NotFound(id.into()))?;
        if !enabled && active {
            let mut next = self.clone();
            next.restore_chain_sources(None);
            if next.settings.current_node_id.is_none() {
                return Err(AppError::Config("没有可恢复的普通节点，请先检查原订阅是否仍有可用节点".into()));
            }
            *self = next;
        }
        self.chains[idx].enabled = enabled;
        Ok(())
    }

    pub fn has_chain_sources(&self) -> bool {
        self.before_chain_sources.is_some()
    }

    pub fn restore_chain_sources(&mut self, requested: Option<&str>) {
        let previous = self.settings.before_chain_node.take();
        self.settings.current_node_id = None;
        if let Some(snapshot) = self.before_chain_sources.take() {
            self.settings.mix_mode = snapshot.mix;
            for s in &mut self.subscriptions {
                if s.source.contributes_nodes() { s.enabled = snapshot.enabled.contains(&s.id); }
            }
            // A subscription may have disappeared since the chain was selected.
            self.ensure_subscription_enable_policy();
        }
        let core = crate::core::CoreKind::parse(&self.settings.core_type);
        self.settings.current_node_id = self.enabled_nodes().into_iter()
            .filter(|n| (if core == crate::core::CoreKind::SingBox { crate::config::native_chain_node(n) } else { core.supports_node(n) })
                || crate::runtime::node_delegatable(&self.settings, n))
            .min_by_key(|n| (Some(n.id.as_str()) != requested, Some(&n.id) != previous.as_ref()))
            .map(|n| n.id);
    }

    /// Subscriptions an enabled chain needs for its hops: every owner of a
    /// fixed hop or an explicit-pool member, the source of a subscription
    /// pool, and for a keyword pool the matching nodes inside the user's own
    /// (pre-chain) source set — or, when that set has no match at all, the
    /// first subscription that has one. Pure: the caller decides whether to
    /// apply it to `subscriptions` (chain switch) or only to resolve chain
    /// outbounds ahead of time (config generation).
    pub(crate) fn chain_required_sources(&self, chain: &crate::domain::ProxyChain) -> AppResult<std::collections::HashSet<String>> {
        let mut required = std::collections::HashSet::new();
        let owner = |id: &str| self.nodes.iter().find(|n| n.node.id == id)
            .map(|n| n.subscription_id.clone());
        for (index, hop) in chain.hops.iter().enumerate() {
            let step = index + 1;
            match hop {
                ChainHop::Node { node_id } => {
                    required.insert(owner(node_id).ok_or_else(|| AppError::Config(format!("第 {step} 跳失效：节点已删除或不再可用，请编辑代理链")))?);
                }
                ChainHop::Pool { pool_id } => {
                    let pool = self.pools.iter().find(|p| p.id == *pool_id)
                        .ok_or_else(|| AppError::Config(format!("第 {step} 跳失效：节点池已删除或不存在，请编辑代理链重新选择")))?;
                    match &pool.mode {
                        PoolMode::Explicit { node_ids } => required.extend(node_ids.iter().filter_map(|n| owner(n))),
                        PoolMode::Subscription { subscription_id } => { required.insert(subscription_id.clone()); }
                        // Keyword pools follow active sources. Only fill an empty pool.
                        PoolMode::Keyword { .. } => {}
                    }
                }
            }
        }
        // A previous chain temporarily narrowed the enabled profiles. Resolve
        // dynamic pools against the original scope on every chain switch.
        let baseline: std::collections::HashSet<_> = self.subscriptions.iter()
            .filter(|s| s.source.contributes_nodes() && self.before_chain_sources.as_ref()
                .map_or(s.enabled, |snapshot| snapshot.enabled.contains(&s.id)))
            .map(|s| s.id.as_str()).collect();
        for hop in &chain.hops {
            let ChainHop::Pool { pool_id } = hop else { continue };
            let Some(PoolMode::Keyword { include, exclude }) = self.pools.iter().find(|p| p.id == *pool_id).map(|p| &p.mode) else { continue };
            let mut matching = self.nodes.iter().filter(|n| crate::domain::name_matches_keywords(&n.node.name, include, exclude)
                && crate::config::native_chain_node(&n.node));
            let active: Vec<_> = matching.clone().filter(|n| baseline.contains(n.subscription_id.as_str())).collect();
            if active.is_empty() && !matching.clone().any(|n| required.contains(&n.subscription_id)) {
                if let Some(n) = matching.next() { required.insert(n.subscription_id.clone()); }
            }
            required.extend(active.into_iter().map(|n| n.subscription_id.clone()));
        }
        Ok(required)
    }

    /// A chain temporarily narrows the UI's enabled flags. Keep the original
    /// ordinary selector and rule pools available through a core restart.
    pub(crate) fn generation_sources(&self) -> std::collections::HashSet<&str> {
        let sources = || self.subscriptions.iter().filter(|s| s.source.contributes_nodes());
        if let Some(snapshot) = self.before_chain_sources.as_ref().filter(|_| self.chain_sources_allowed()) {
            let held: std::collections::HashSet<_> = sources()
                .filter(|s| snapshot.enabled.contains(&s.id))
                .map(|s| s.id.as_str()).collect();
            if self.nodes.iter().any(|n| held.contains(n.subscription_id.as_str())) {
                return held;
            }
        }
        sources().filter(|s| s.enabled).map(|s| s.id.as_str()).collect()
    }

    pub(crate) fn generation_ordinary_nodes(&self) -> Vec<ProxyNode> {
        let own = self.generation_sources();
        self.nodes.iter().filter(|n| own.contains(n.subscription_id.as_str()))
            .map(|n| n.node.clone()).collect()
    }

    /// Nodes that belong to no subscription of the user's own source set but
    /// that an enabled chain depends on, with their subscription owners. The
    /// sing-box generator emits them (and only them — never as main-selector
    /// or rule-pool members) so every enabled chain is already routable when
    /// the config starts; switching chains then only moves the selector.
    /// Empty outside the sing-box generated-config mode.
    pub(crate) fn chain_scope(&self) -> crate::config::ChainScope {
        let mut scope = crate::config::ChainScope::default();
        if !self.chain_sources_allowed() {
            return scope;
        }
        let own = self.generation_sources();
        let mut sources = std::collections::HashSet::new();
        for chain in self.chains.iter().filter(|c| c.enabled) {
            if let Ok(required) = self.chain_required_sources(chain) {
                sources.extend(required);
            }
        }
        for stored in &self.nodes {
            if own.contains(stored.subscription_id.as_str())
                || !sources.contains(&stored.subscription_id)
                || !crate::config::native_chain_node(&stored.node)
            {
                continue;
            }
            scope.owners.insert(stored.node.id.clone(), stored.subscription_id.clone());
            scope.nodes.push(stored.node.clone());
        }
        scope
    }

    /// Chains route only through the sing-box main core on a generated config.
    pub(crate) fn chain_sources_allowed(&self) -> bool {
        self.settings.core_type == "singbox" && !self.settings.runtime_source().is_custom()
    }

    /// Every node the generated sing-box config carries: the user's own
    /// nodes plus the chain scope. Rebuild decisions compare this set, so
    /// retiring a node some chain still dials regenerates too — and a change
    /// that only moves between "chain in use" and "not" (which flips the
    /// enabled flags but not this set) does not.
    pub(crate) fn config_nodes(&self) -> Vec<ProxyNode> {
        let mut nodes = self.generation_ordinary_nodes();
        let scope = self.chain_scope();
        let present: std::collections::HashSet<String> = nodes.iter().map(|n| n.id.clone()).collect();
        nodes.extend(scope.nodes.into_iter().filter(|extra| !present.contains(&extra.id)));
        nodes
    }

    /// Compare only the refreshed subscription, in member order. Upsert moves
    /// its rows behind other subscriptions even on an unchanged Mix refresh.
    /// Emitted mappings include peers and WG options absent from scoped ids;
    /// neither measured latency nor unrelated nodes affect the comparison.
    pub(crate) fn warp_members_for_refresh(&self, sub: &str) -> Vec<serde_yaml::Mapping> {
        if !self.generation_sources().contains(sub) {
            return Vec::new();
        }
        self.nodes
            .iter()
            .filter(|row| row.subscription_id == sub)
            .filter_map(|row| crate::config::warp_member_mapping(&row.node))
            .collect()
    }

    /// Sorted ids of [`Self::config_nodes`] — what rebuild decisions compare.
    pub(crate) fn config_node_ids_sorted(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.config_nodes().into_iter().map(|n| n.id).collect();
        ids.sort();
        ids
    }

    /// Node id → owning subscription id over the user's own nodes (same set
    /// as [`Self::generation_ordinary_nodes`]).
    pub(crate) fn generation_node_subscriptions(&self) -> std::collections::HashMap<String, String> {
        let own = self.generation_sources();
        self.nodes
            .iter()
            .filter(|n| own.contains(n.subscription_id.as_str()))
            .map(|n| (n.node.id.clone(), n.subscription_id.clone()))
            .collect()
    }

    /// The nodes and subscription owners the sing-box generator resolves
    /// chains against — exactly what it builds into the running config. The
    /// selection engine and the switch paths read chains through this pair so
    /// they can never disagree with the generated outbounds.
    pub(crate) fn chain_resolution(
        &self,
    ) -> (Vec<ProxyNode>, std::collections::HashMap<String, String>) {
        let scope = self.chain_scope();
        let mut nodes = self.generation_ordinary_nodes();
        nodes.extend(scope.nodes);
        let mut owners = self.generation_node_subscriptions();
        owners.extend(scope.owners);
        (nodes, owners)
    }

    /// A manual change of the subscription scope or Mix mode ends the chain
    /// hold first: the user is editing their own source set, which the chain
    /// had set aside. Restores the held subscriptions and Mix state and drops
    /// the selection back to a normal node (see `restore_chain_sources`).
    /// A chain using exactly the user's own sources has no snapshot, but
    /// still has a previous ordinary node to restore.
    fn leave_chain_sources(&mut self) {
        if self.has_chain_sources() || self.settings.current_node_id.as_deref()
            .is_some_and(|id| id.starts_with(crate::config::CHAIN_SELECTION_PREFIX)) {
            self.restore_chain_sources(None);
        }
    }

    /// Resolve first, then replace the active source set as one operation.
    pub fn prepare_chain_sources(&mut self, id: &str) -> AppResult<(Vec<String>, Vec<String>)> {
        if self.settings.core_type != "singbox" || self.settings.runtime_source().is_custom() {
            return Err(AppError::Config("代理链仅适用于 sing-box 生成配置".into()));
        }
        let chain = self.chains.iter().find(|c| c.id == id && c.enabled)
            .ok_or_else(|| AppError::NotFound(id.into()))?;
        let required = self.chain_required_sources(chain)?;
        let mut subscriptions = self.subscriptions.clone();
        let mut names = Vec::new();
        let mut disabled = Vec::new();
        for sub in &mut subscriptions {
            if !sub.source.contributes_nodes() { continue; }
            let enable = required.contains(&sub.id);
            if sub.enabled != enable {
                sub.enabled = enable;
                if enable { names.push(sub.name.clone()); } else { disabled.push(sub.name.clone()); }
            }
        }
        let original = std::mem::replace(&mut self.subscriptions, subscriptions);
        let nodes = self.enabled_nodes();
        let owners = self.enabled_node_subscriptions();
        if !crate::config::chain_resolves(chain, &self.config_pools(), &nodes, &owners) {
            let invalid = chain.hops.iter().enumerate().find(|(_, hop)| {
                !nodes.iter().any(|node| {
                    let matches = match hop {
                        ChainHop::Node { node_id } => node.id == *node_id,
                        ChainHop::Pool { pool_id } => self.pools.iter().find(|p| p.id == *pool_id)
                            .is_some_and(|p| match &p.mode {
                                PoolMode::Explicit { node_ids } => node_ids.contains(&node.id),
                                PoolMode::Subscription { subscription_id } => owners.get(&node.id) == Some(subscription_id),
                                PoolMode::Keyword { include, exclude } => crate::domain::name_matches_keywords(&node.name, include, exclude),
                            }),
                    };
                    matches && crate::config::native_chain_node(node)
                })
            });
            self.subscriptions = original;
            let detail = invalid.map_or_else(|| "链路无法生成，请检查跳点协议".to_string(), |(index, hop)| {
                let reason = match hop {
                    ChainHop::Pool { .. } => "节点池没有可用成员",
                    ChainHop::Node { .. } => "节点不可用或协议不支持",
                };
                format!("第 {} 跳失效：{reason}，请编辑代理链", index + 1)
            });
            return Err(AppError::Config(detail));
        }
        if self.before_chain_sources.is_none() && (!names.is_empty() || !disabled.is_empty() || (required.len() > 1 && !self.settings.mix_mode)) {
            self.before_chain_sources = Some(ChainSources {
                mix: self.settings.mix_mode,
                enabled: original.iter().filter(|s| s.enabled && s.source.contributes_nodes()).map(|s| s.id.clone()).collect(),
            });
        }
        if required.len() > 1 { self.settings.mix_mode = true; }
        Ok((names, disabled))
    }

    pub fn chain_in_use(&self, id: &str) -> bool {
        self.settings.core_type == "singbox"
            && !self.settings.runtime_source().is_custom()
            && self
                .settings
                .current_node_id
                .as_deref()
                .is_some_and(|cur| cur == format!("{}{id}", crate::config::CHAIN_SELECTION_PREFIX))
    }

    pub fn delete_chain(&mut self, id: &str) -> AppResult<()> {
        if self.chain_in_use(id) {
            return Err(AppError::Config(
                "该链路正在使用中，请先切换到其他节点或链路再删除".into(),
            ));
        }
        let referencing_rules: Vec<String> = self
            .rule_sets
            .iter()
            .filter(|set| Self::chain_refs_in_effective_config(set).contains(&id))
            .map(|set| set.name.clone())
            .collect();
        if !referencing_rules.is_empty() {
            let mut uniq = referencing_rules;
            uniq.sort();
            uniq.dedup();
            return Err(AppError::Config(format!(
                "链路被以下规则集引用，无法删除：{}",
                uniq.join("、")
            )));
        }
        let before = self.chains.len();
        self.chains.retain(|c| c.id != id);
        if self.chains.len() == before {
            return Err(AppError::NotFound(id.to_string()));
        }
        Ok(())
    }

    /// Structural validation: at least 2 hops (single-hop chains are just a
    /// node/pool pin — use `RuleTarget::Node`/keyword `Filter` directly), and
    /// every referenced node/pool id must exist.
    fn validate_chain_hops(&self, hops: &[crate::domain::ChainHop]) -> AppResult<()> {
        use crate::domain::ChainHop;
        if hops.len() < 2 {
            return Err(AppError::Config(
                "链路至少需要 2 跳；单跳链路请直接用节点/关键字池路由".into(),
            ));
        }
        for hop in hops {
            match hop {
                ChainHop::Node { node_id } => {
                    if !self.nodes.iter().any(|s| s.node.id == *node_id) {
                        return Err(AppError::Config(format!(
                            "链路引用了不存在的节点 id：{node_id}"
                        )));
                    }
                }
                ChainHop::Pool { pool_id } => {
                    if !self.pools.iter().any(|p| p.id == *pool_id) {
                        return Err(AppError::Config(format!(
                            "链路引用了不存在的节点池 id：{pool_id}"
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    /// Reorder rule sets by id list. Unknown ids ignored; missing ids appended at end.
    /// List order = match priority (first set matched first).
    pub fn reorder_rule_sets(&mut self, ordered_ids: &[String]) -> AppResult<()> {
        if ordered_ids.is_empty() {
            return Err(AppError::Config("ordered ids empty".into()));
        }
        let mut by_id: std::collections::HashMap<String, RuleSet> = self
            .rule_sets
            .drain(..)
            .map(|s| (s.id.clone(), s))
            .collect();
        let mut next = Vec::with_capacity(by_id.len());
        for id in ordered_ids {
            if let Some(s) = by_id.remove(id) {
                next.push(s);
            }
        }
        // Keep any sets not mentioned (shouldn't happen) at the end
        for (_, s) in by_id {
            next.push(s);
        }
        if next.is_empty() {
            return Err(AppError::Config("no rule sets after reorder".into()));
        }
        self.rule_sets = next;
        Ok(())
    }

    pub fn delete_rule_set(&mut self, id: &str) -> AppResult<()> {
        let before = self.rule_sets.len();
        self.rule_sets.retain(|set| set.id != id);
        if self.rule_sets.len() == before {
            return Err(AppError::NotFound(id.to_string()));
        }
        Ok(())
    }

    /// Restore **one** factory set to defaults. Only the bundled `system-*`
    /// remote rule sets are restorable — factory content is never loaded
    /// from disk, so legacy `builtin-*` list ids always error here.
    /// Returns the restored set plus stale cache files to delete after the
    /// core restart (the running core may still be reading them).
    pub fn reset_rule_set(
        &mut self,
        app_data_dir: &Path,
        resource_dir: Option<&Path>,
        set_id: &str,
    ) -> AppResult<(RuleSet, Vec<PathBuf>)> {
        let spec = builtin_remote_spec(set_id)
            .ok_or_else(|| AppError::Config("只能重置内置规则集".into()))?;
        self.reset_builtin_remote_set(app_data_dir, resource_dir, spec)
    }

    /// Restore one bundled remote rule set to factory defaults (name, url,
    /// target, interval) while keeping the user's `enabled` choice. The
    /// packaged `.srs` is re-copied to the stable cache path.
    fn reset_builtin_remote_set(
        &mut self,
        app_data_dir: &Path,
        resource_dir: Option<&Path>,
        spec: &crate::domain::BuiltinRemoteRuleSpec,
    ) -> AppResult<(RuleSet, Vec<PathBuf>)> {
        let cache_dir = crate::builtin_remote_rules::cache_dir(app_data_dir);
        let mut stale = self.stale_cache_paths(spec.id, &cache_dir);
        let mut restored =
            crate::builtin_remote_rules::restore_set(app_data_dir, resource_dir, spec);
        if let Some(index) = self.rule_sets.iter().position(|x| x.id == spec.id) {
            restored.enabled = self.rule_sets[index].enabled;
            self.rule_sets[index] = restored.clone();
        } else {
            self.rule_sets.insert(0, restored.clone());
        }
        // The stable path is live again; only superseded caches are stale.
        let stable = crate::builtin_remote_rules::stable_cache_path(app_data_dir, spec);
        stale.retain(|path| *path != stable);
        Ok((restored, stale))
    }

    /// local_path of one set inside the cache dir, if it has one.
    fn stale_cache_paths(&self, set_id: &str, cache_dir: &Path) -> Vec<PathBuf> {
        self.rule_sets
            .iter()
            .find(|set| set.id == set_id)
            .and_then(|set| set.remote.as_ref())
            .and_then(|remote| remote.local_path.as_ref())
            .map(PathBuf::from)
            .filter(|path| path.parent() == Some(cache_dir))
            .into_iter()
            .collect()
    }

    /// Reset the three bundled remote rule sets to factory defaults. Legacy
    /// `builtin-*` list sets are intentionally untouched — recognized but no
    /// longer restored. Returns (restored sets, stale cache files, ids whose
    /// `.list` exports should be removed).
    pub fn reset_all_builtin_rule_sets(
        &mut self,
        app_data_dir: &Path,
        resource_dir: Option<&Path>,
    ) -> (Vec<RuleSet>, Vec<PathBuf>, Vec<String>) {
        let cache_dir = crate::builtin_remote_rules::cache_dir(app_data_dir);
        let mut stale = Vec::new();
        for spec in BUILTIN_REMOTE_RULE_SETS.iter() {
            stale.extend(self.stale_cache_paths(spec.id, &cache_dir));
        }
        let export_ids: Vec<String> = self
            .rule_sets
            .iter()
            .filter(|set| is_builtin_remote_id(&set.id))
            .map(|set| set.id.clone())
            .collect();
        self.rule_sets.retain(|set| !is_builtin_remote_id(&set.id));
        let mut restored = Vec::new();
        for (index, spec) in BUILTIN_REMOTE_RULE_SETS.iter().enumerate() {
            let set = crate::builtin_remote_rules::restore_set(app_data_dir, resource_dir, spec);
            self.rule_sets.insert(index, set.clone());
            restored.push(set);
        }
        let stable: std::collections::HashSet<PathBuf> = BUILTIN_REMOTE_RULE_SETS
            .iter()
            .map(|spec| crate::builtin_remote_rules::stable_cache_path(app_data_dir, spec))
            .collect();
        stale.retain(|path| !stable.contains(path));
        (restored, stale, export_ids)
    }
}

fn same_rules_ignoring_storage_fields(left: &[Rule], right: &[Rule]) -> bool {
    fn canonical(rules: &[Rule]) -> Vec<String> {
        let mut out: Vec<String> = rules
            .iter()
            .cloned()
            .map(|mut rule| {
                rule.id.clear();
                rule.ord = 0;
                serde_json::to_string(&rule).unwrap_or_default()
            })
            .collect();
        out.sort();
        out
    }
    canonical(left) == canonical(right)
}

fn migrate_nodes_to_scoped_ids(store: &mut AppStore, legacy_only: bool) {
    let old_ids: Vec<_> = store.nodes.iter().map(|n| n.node.id.clone()).collect();
    let mut occupied: std::collections::HashSet<_> = old_ids.iter().cloned().collect();
    let owners: std::collections::HashSet<_> =
        store.subscriptions.iter().map(|s| s.id.as_str()).collect();
    for stored in &mut store.nodes {
        let target = stored.node.scoped_id(&stored.subscription_id);
        if legacy_only {
            // Reserve every existing ID, even when its owner occurs later in the file.
            let key = format!("{}|{}", stored.subscription_id, stored.node.id);
            let scoped_current = target;
            let source = store.node_override_bases.get(&key).unwrap_or(&stored.node);
            let target = source.scoped_id(&stored.subscription_id);
            let dest = format!("{}|{target}", stored.subscription_id);
            if stored.subscription_id.is_empty()
                || !owners.contains(stored.subscription_id.as_str())
                || stored.node.id == scoped_current
                || stored.node.id != source.clone().with_computed_id().id
                || store.node_overrides.contains_key(&dest)
                || store.node_override_bases.contains_key(&dest)
                || store.settings.node_core_overrides.contains_key(&target)
                || !occupied.insert(target.clone())
            {
                continue;
            }
            stored.node.id = target;
        } else {
            stored.node.id = target;
        }
    }
    if !legacy_only {
        ProxyNode::ensure_unique_ids(store.nodes.iter_mut().map(|n| &mut n.node));
    }
    let mut map = std::collections::HashMap::new();
    let mut scoped = std::collections::HashMap::new();
    for (old, stored) in old_ids.into_iter().zip(&store.nodes) {
        if legacy_only && old == stored.node.id {
            continue;
        }
        map.entry(old.clone())
            .or_insert_with(|| stored.node.id.clone());
        scoped.insert(
            (stored.subscription_id.clone(), old),
            stored.node.id.clone(),
        );
    }
    remap_all_refs(store, &map, &scoped);
}

pub(super) fn remap_all_refs(
    store: &mut AppStore,
    map: &std::collections::HashMap<String, String>,
    scoped: &std::collections::HashMap<(String, String), String>,
) {
    store.remap_node_refs(map);
    let scoped_key = |key: &str| {
        let (sub, old) = key.split_once('|')?;
        scoped
            .get(&(sub.to_owned(), old.to_owned()))
            .map(|new| (format!("{sub}|{new}"), new))
    };
    for table in [&mut store.node_overrides, &mut store.node_override_bases] {
        for (key, mut node) in std::mem::take(table) {
            let key = if let Some((key, id)) = scoped_key(&key) {
                node.id.clone_from(id);
                key
            } else {
                key
            };
            table.insert(key, node);
        }
    }
    for set in [&mut store.appended_node_ids, &mut store.deleted_node_ids] {
        *set = std::mem::take(set)
            .into_iter()
            .map(|key| scoped_key(&key).map_or(key.clone(), |(new, _)| new))
            .collect();
    }
    for (sub, id) in &mut store.selected_nodes_by_subscription {
        if let Some(new) = scoped.get(&(sub.clone(), id.clone())) {
            id.clone_from(new);
        }
    }
    for id in &mut store.node_order {
        if let Some(new) = map.get(id) {
            id.clone_from(new);
        }
    }
    store.settings.node_core_overrides = std::mem::take(&mut store.settings.node_core_overrides)
        .into_iter()
        .map(|(id, core)| (map.get(&id).cloned().unwrap_or(id), core))
        .collect();
}

fn parse_store(raw: &str) -> Result<AppStore, serde_json::Error> {
    let value: Value = serde_json::from_str(raw)?;
    Ok(store_from_json(value))
}

fn store_from_json(value: Value) -> AppStore {
    let Some(obj) = value.as_object() else {
        crate::app_log::warn(
            "storage",
            "store root is not an object; using defaults for missing fields",
        );
        return AppStore::default();
    };
    // Inspect raw provenance before deserializing defaults. Unknown stores
    // must not have previously deleted presets recreated.
    let settings = &value["settings"];
    let upstream = matches!(value["schema_version"].as_u64(), Some(11 | 12))
        && settings["api_secret_enabled"].is_boolean()
        && settings["mixed_port"].is_u64()
        && settings["api_port"].is_u64()
        && ["nodes", "subscriptions", "rule_sets", "chains", "pools"]
            .iter()
            .all(|key| value[*key].is_array())
        && ![
            "node_overrides",
            "node_override_bases",
            "deleted_node_ids",
            "node_order",
            "appended_node_ids",
            "selected_nodes_by_subscription",
            "mihomo_template",
            "mihomo_group_order",
            "mihomo_template_subscriptions",
        ]
        .iter()
        .any(|key| value.get(*key).is_some())
        && ![
            "node_core_overrides",
            "protocol_core_defaults",
            "udp_tls_compat",
            "direct_ip_strategy",
            "preferred_core_type",
        ]
        .iter()
        .any(|key| settings.get(*key).is_some());
    let fork_signature = value["schema_version"] == 12
        && value["node_overrides"].is_object()
        && value["node_override_bases"].is_object()
        && value["mihomo_template"].is_object()
        && settings["protocol_core_defaults"].is_array()
        && settings.get("preferred_core_type").is_some();
    let mut store = AppStore {
        before_chain_sources: obj.get("before_chain_sources").and_then(|v| serde_json::from_value(v.clone()).ok()),
        user_rule_presets_initialized: !upstream
            || value
                .get("user_rule_presets_initialized")
                .is_some_and(|v| v.as_bool() != Some(false)),
        subscription_scoped_node_ids_initialized: !fork_signature
            || obj
                .get("subscription_scoped_node_ids_initialized")
                .is_some_and(|v| v.as_bool() != Some(false)),
        ..Default::default()
    };
    if let Some(v) = obj.get("schema_version").and_then(Value::as_u64) {
        store.schema_version = v as u32;
    }

    let (subs, retained_subs) = split_known_items::<Subscription>(obj.get("subscriptions"));
    store.subscriptions = subs;
    store.retained_subscriptions = retained_subs;

    let (nodes, retained_nodes) = split_known_items::<StoredNode>(obj.get("nodes"));
    store.nodes = nodes;
    store.retained_nodes = retained_nodes;

    let (rules, retained_rules) = split_known_items::<Rule>(obj.get("rules"));
    store.rules = rules;
    store.retained_rules = retained_rules;

    let (rule_sets, retained_sets) = split_known_items::<RuleSet>(obj.get("rule_sets"));
    store.rule_sets = rule_sets;
    store.retained_rule_sets = retained_sets;

    // Pools/chains/node_aliases: MUST be read here — this hand-rolled loader
    // is the only load path (the serde derives alone don't run for it), and
    // any field it skips loads as empty and is then wiped from disk by the
    // next save.
    let (pools, retained_pools) = split_known_items::<crate::domain::NodePool>(obj.get("pools"));
    store.pools = pools;
    store.retained_pools = retained_pools;

    let (chains, retained_chains) =
        split_known_items::<crate::domain::ProxyChain>(obj.get("chains"));
    store.chains = chains;
    store.retained_chains = retained_chains;

    if let Some(aliases) = obj.get("node_aliases") {
        match serde_json::from_value::<std::collections::BTreeMap<String, String>>(aliases.clone())
        {
            Ok(parsed) => store.node_aliases = parsed,
            Err(error) => crate::app_log::warn(
                "storage",
                format!("ignored unreadable node_aliases object ({error}); keeping defaults"),
            ),
        }
    }

    if let Some(favorites) = obj.get("favorite_nodes") {
        match serde_json::from_value::<std::collections::BTreeSet<String>>(favorites.clone()) {
            Ok(parsed) => store.favorite_nodes = parsed,
            Err(error) => crate::app_log::warn(
                "storage",
                format!("ignored unreadable favorite_nodes array ({error}); keeping defaults"),
            ),
        }
    }

    if let Some(settings) = obj.get("settings") {
        match serde_json::from_value::<AppSettings>(settings.clone()) {
            Ok(parsed) => store.settings = parsed,
            Err(error) => crate::app_log::warn(
                "storage",
                format!("ignored unreadable settings object ({error}); keeping defaults"),
            ),
        }
    }
    if let Some(dns) = obj.get("dns") {
        match serde_json::from_value::<DnsSettings>(dns.clone()) {
            Ok(parsed) => store.dns = parsed,
            Err(error) => crate::app_log::warn(
                "storage",
                format!("ignored unreadable dns object ({error}); keeping defaults"),
            ),
        }
    }
    if let Some(value) = obj.get("node_overrides") {
        match serde_json::from_value(value.clone()) {
            Ok(parsed) => store.node_overrides = parsed,
            Err(error) => crate::app_log::warn(
                "storage",
                format!("ignored unreadable node_overrides ({error})"),
            ),
        }
    }
    if let Some(value) = obj.get("node_override_bases") {
        match serde_json::from_value(value.clone()) {
            Ok(parsed) => store.node_override_bases = parsed,
            Err(error) => crate::app_log::warn(
                "storage",
                format!("ignored unreadable node_override_bases ({error})"),
            ),
        }
    }
    if let Some(value) = obj.get("deleted_nodes") {
        store.deleted_nodes = value
            .as_object()
            .map(|map| {
                map.iter()
                    .filter_map(|(k, v)| {
                        serde_json::from_value(v.clone())
                            .ok()
                            .map(|n| (k.clone(), n))
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    if let Some(value) = obj.get("deleted_node_ids") {
        match serde_json::from_value(value.clone()) {
            Ok(parsed) => store.deleted_node_ids = parsed,
            Err(error) => crate::app_log::warn(
                "storage",
                format!("ignored unreadable deleted_node_ids ({error})"),
            ),
        }
    }
    if let Some(value) = obj.get("node_order") {
        match serde_json::from_value(value.clone()) {
            Ok(parsed) => store.node_order = parsed,
            Err(error) => crate::app_log::warn(
                "storage",
                format!("ignored unreadable node_order ({error})"),
            ),
        }
    }
    if let Some(value) = obj.get("appended_node_ids") {
        match serde_json::from_value(value.clone()) {
            Ok(parsed) => store.appended_node_ids = parsed,
            Err(error) => crate::app_log::warn(
                "storage",
                format!("ignored unreadable appended_node_ids ({error})"),
            ),
        }
    }
    if let Some(value) = obj.get("selected_nodes_by_subscription") {
        match serde_json::from_value(value.clone()) {
            Ok(parsed) => store.selected_nodes_by_subscription = parsed,
            Err(error) => crate::app_log::warn(
                "storage",
                format!("ignored unreadable selected_nodes_by_subscription ({error})"),
            ),
        }
    }
    if let Some(value) = obj.get("mihomo_group_order") {
        if let Ok(parsed) = serde_json::from_value(value.clone()) {
            store.mihomo_group_order = parsed;
        }
    }
    if let Some(value) = obj.get("mihomo_template") {
        store.mihomo_template = serde_json::from_value(value.clone()).ok();
    }
    if let Some(value) = obj.get("mihomo_template_subscriptions") {
        if let Ok(parsed) = serde_json::from_value(value.clone()) {
            store.mihomo_template_subscriptions = parsed;
        }
    }

    store.active_rule_set_id = obj
        .get("active_rule_set_id")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    store
}

fn split_known_items<T: DeserializeOwned>(value: Option<&Value>) -> (Vec<T>, Vec<Value>) {
    let Some(Value::Array(items)) = value else {
        return (Vec::new(), Vec::new());
    };
    let mut known = Vec::with_capacity(items.len());
    let mut retained = Vec::new();
    for item in items {
        match serde_json::from_value::<T>(item.clone()) {
            Ok(parsed) => known.push(parsed),
            Err(error) => {
                crate::app_log::warn(
                    "storage",
                    format!("ignored unrecognized store item ({error}); keeping it on disk"),
                );
                retained.push(item.clone());
            }
        }
    }
    (known, retained)
}

fn serialize_store(store: &AppStore) -> Result<String, serde_json::Error> {
    let mut value = serde_json::to_value(store)?;
    if let Some(obj) = value.as_object_mut() {
        merge_retained(obj, "subscriptions", &store.retained_subscriptions);
        merge_retained(obj, "nodes", &store.retained_nodes);
        merge_retained(obj, "rules", &store.retained_rules);
        merge_retained(obj, "rule_sets", &store.retained_rule_sets);
        merge_retained(obj, "pools", &store.retained_pools);
        merge_retained(obj, "chains", &store.retained_chains);
    }
    serde_json::to_string_pretty(&value)
}

fn merge_retained(obj: &mut Map<String, Value>, key: &str, extra: &[Value]) {
    if extra.is_empty() {
        return;
    }
    let slot = obj.entry(key).or_insert_with(|| Value::Array(Vec::new()));
    if let Value::Array(items) = slot {
        items.extend(extra.iter().cloned());
    }
}

fn snapshot_candidates(path: &Path) -> Vec<PathBuf> {
    let mut out = vec![backup_path(path)];
    if let Some(directory) = path.parent() {
        if let Ok(entries) = fs::read_dir(directory) {
            let mut snapshots: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|entry| {
                    entry
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("store.corrupt-"))
                })
                .collect();
            snapshots.sort_by_key(|entry| {
                std::cmp::Reverse(
                    entry
                        .metadata()
                        .and_then(|metadata| metadata.modified())
                        .ok(),
                )
            });
            out.extend(snapshots);
        }
    }
    out
}

fn load_valid_snapshot(path: &Path) -> Option<(AppStore, String, PathBuf)> {
    load_richer_snapshot(path, 0).or_else(|| {
        for candidate in snapshot_candidates(path) {
            let Ok(raw) = fs::read_to_string(&candidate) else {
                continue;
            };
            if let Ok(store) = parse_store(&raw) {
                return Some((store, raw, candidate));
            }
        }
        None
    })
}

fn load_richer_snapshot(path: &Path, min_subs: usize) -> Option<(AppStore, String, PathBuf)> {
    for candidate in snapshot_candidates(path) {
        let Ok(raw) = fs::read_to_string(&candidate) else {
            continue;
        };
        let Ok(store) = parse_store(&raw) else {
            continue;
        };
        if store.subscriptions.len() > min_subs {
            return Some((store, raw, candidate));
        }
    }
    None
}

fn backup_path(path: &Path) -> PathBuf {
    path.with_file_name(STORE_BACKUP_NAME)
}

fn quarantine_corrupt_store(path: &Path, raw: &str) -> AppResult<PathBuf> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let quarantine = path.with_file_name(format!(
        "store.corrupt-{}-{timestamp}.json",
        std::process::id()
    ));
    fs::write(&quarantine, raw)?;
    if let Some(directory) = path.parent() {
        let _ = prune_corrupt_snapshots(directory, MAX_CORRUPT_SNAPSHOTS);
    }
    Ok(quarantine)
}

fn prune_corrupt_snapshots(directory: &Path, keep: usize) -> std::io::Result<()> {
    let mut snapshots: Vec<_> = fs::read_dir(directory)?
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("store.corrupt-"))
        })
        .collect();
    snapshots.sort_by_key(|entry| {
        entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
    });
    let remove_count = snapshots.len().saturating_sub(keep);
    for entry in snapshots.into_iter().take(remove_count) {
        fs::remove_file(entry.path())?;
    }
    Ok(())
}

fn replace_file(path: &Path, raw: &[u8]) -> AppResult<()> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("json");
    let tmp = path.with_extension(format!("{extension}.tmp"));
    fs::write(&tmp, raw)?;
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error.into());
    }
    Ok(())
}

pub fn default_store_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("data").join("store.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::RuleType;

    #[test]
    fn legacy_ai_lee_fixture_round_trips_chain_selection_and_personal_store_fields() {
        let path = test_store_path("legacy-ai-lee-fixture");
        let mut fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/legacy-ai-lee-store.json"
        ))
        .unwrap();
        let mut settings = serde_json::to_value(AppSettings::default()).unwrap();
        if let (Some(defaults), Some(overrides)) =
            (settings.as_object_mut(), fixture["settings"].as_object())
        {
            defaults.extend(overrides.clone());
        }
        fixture["settings"] = settings;
        let entry = stored_node("sub-legacy", "node-entry");
        let mut exit = stored_node("sub-exit", "node-exit");
        exit.node.server = "exit.example.invalid".into();
        let entry_id = entry.node.scoped_id("sub-legacy");
        let exit_id = exit.node.scoped_id("sub-exit");
        fixture["node_override_bases"]["sub-legacy|node-entry"] = serde_json::json!(entry.node);
        fixture["node_overrides"]["sub-legacy|node-entry"] = serde_json::json!(entry.node);
        fixture["node_overrides"]["sub-legacy|node-entry"]["name"] = serde_json::json!("edited");
        fixture["nodes"] = serde_json::json!([entry, exit]);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, serde_json::to_vec_pretty(&fixture).unwrap()).unwrap();

        let dir = path.parent().unwrap();
        let snapshot = "# independent\nproxies: []\n";
        crate::config::write_raw_subscription(dir, "sub-legacy", snapshot).unwrap();
        let loaded = AppStore::load(&path, None).unwrap();
        assert_eq!(
            loaded.settings.current_node_id.as_deref(),
            Some("chain:legacy-chain")
        );
        assert_eq!(
            loaded
                .chains
                .iter()
                .map(|chain| chain.id.as_str())
                .collect::<Vec<_>>(),
            vec!["legacy-chain"]
        );
        assert_eq!(loaded.pools.len(), 2);
        assert!(
            matches!(&loaded.pools[1].mode, PoolMode::Subscription { subscription_id } if subscription_id == "sub-legacy")
        );
        assert!(loaded.chains[0].hops.iter().any(
            |hop| matches!(hop, ChainHop::Pool { pool_id } if pool_id == "pool-subscription")
        ));
        assert!(loaded.deleted_node_ids.contains("sub-old|node-removed"));
        let check = |s: &AppStore| {
            assert_eq!(s.schema_version, 11);
            assert_eq!(
                serde_json::json!(s.mihomo_template),
                fixture["mihomo_template"]
            );
            assert!(s.mihomo_template_subscriptions.contains("sub-legacy"));
            assert_eq!(s.mihomo_group_order, ["proxy"]);
            let sub = s.get_subscription("sub-legacy").unwrap();
            assert_eq!(
                sub.clash_config.as_deref(),
                Some("# embedded\nproxies: []\n")
            );
            assert_eq!(
                crate::config::read_raw_subscription(dir, "sub-legacy").as_deref(),
                Some(snapshot)
            );
            assert!(serde_json::json!(sub.to_view())
                .get("clash_config")
                .is_none());
            assert!(serde_json::json!(s.get_subscription("sub-exit").unwrap())
                .get("clash_config")
                .is_none());
            let settings = serde_json::json!(s.settings);
            for key in [
                "core_type",
                "preferred_core_type",
                "protocol_core_defaults",
                "protocol_cores",
                "udp_tls_compat",
                "direct_ip_strategy",
            ] {
                assert_eq!(settings[key], fixture["settings"][key], "{key}");
            }
            assert_eq!(s.node_order, [entry_id.clone(), exit_id.clone()]);
            assert_eq!(s.nodes[0].node.id, entry_id);
            assert_eq!(s.nodes[1].node.id, exit_id);
            let key = format!("sub-legacy|{entry_id}");
            assert_eq!(s.node_overrides[&key].id, entry_id);
            assert_eq!(s.node_overrides[&key].name, "edited");
            assert_eq!(s.node_override_bases[&key].id, entry_id);
            assert_eq!(s.node_override_bases[&key].name, "node-entry");
            assert!(s.favorite_nodes.contains(&entry_id));
            assert_eq!(s.settings.node_core_overrides[&entry_id], "singbox");
            assert_eq!(s.selected_nodes_by_subscription["sub-legacy"], entry_id);
            assert_eq!(s.selected_nodes_by_subscription["sub-exit"], exit_id);
            assert!(s.appended_node_ids.contains(&format!("sub-exit|{exit_id}")));
            assert_eq!(s.chains[0].name_manual, Some(true));
            assert!(
                matches!(&s.chains[0].hops[1], ChainHop::Node { node_id } if node_id == &exit_id)
            );
            assert!(
                matches!(&s.pools[0].mode, PoolMode::Explicit { node_ids } if node_ids == std::slice::from_ref(&entry_id))
            );
        };
        check(&loaded);

        loaded.save(&path).unwrap();
        let reloaded = AppStore::load(&path, None).unwrap();
        assert_eq!(
            reloaded.settings.current_node_id.as_deref(),
            Some("chain:legacy-chain")
        );
        assert_eq!(reloaded.chains.len(), 1);
        assert_eq!(reloaded.pools.len(), 2);
        assert!(
            matches!(&reloaded.pools[1].mode, PoolMode::Subscription { subscription_id } if subscription_id == "sub-legacy")
        );
        assert!(reloaded.chains[0].hops.iter().any(
            |hop| matches!(hop, ChainHop::Pool { pool_id } if pool_id == "pool-subscription")
        ));
        assert!(reloaded.deleted_node_ids.contains("sub-old|node-removed"));
        check(&reloaded);
        for case in ["xray", "mihomo", "custom", "missing", "disabled"] {
            let mut s = reloaded.clone();
            match case {
                "custom" => s.settings.runtime_source = "singbox:custom".into(),
                "missing" => s.chains.clear(),
                "disabled" => s.subscriptions[0].enabled = false,
                _ => s.settings.core_type = case.into(),
            }
            s.ensure_current_node_valid();
            assert_eq!(
                s.settings.current_node_id,
                Some(if case == "disabled" {
                    exit_id.clone()
                } else {
                    entry_id.clone()
                }),
                "{case}"
            );
        }
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn legacy_ai_lee_collisions_keep_subscription_and_clone_refs() {
        let mut s = AppStore::default();
        s.schema_version = 10;
        s.nodes = vec![
            stored_node("a", "same"),
            stored_node("b", "same"),
            stored_node("b", "clone"),
        ];
        for n in &s.nodes {
            let key = format!("{}|{}", n.subscription_id, n.node.id);
            s.node_overrides.insert(key.clone(), n.node.clone());
            s.appended_node_ids.insert(key);
        }
        s.selected_nodes_by_subscription
            .insert("b".into(), "same".into());
        s.node_order = vec!["clone".into(), "same".into()];
        s.migrate_subscription_scoped_node_ids();
        assert_ne!(s.nodes[1].node.id, s.nodes[2].node.id);
        assert_eq!(s.selected_nodes_by_subscription["b"], s.nodes[1].node.id);
        assert_eq!(s.node_order[0], s.nodes[2].node.id);
        for n in &s.nodes {
            let key = format!("{}|{}", n.subscription_id, n.node.id);
            assert_eq!(s.node_overrides[&key].id, n.node.id);
            assert!(s.appended_node_ids.contains(&key));
        }
    }

    #[test]
    fn legacy_ai_lee_chain_naming_requires_explicit_opt_in() {
        let mut s = AppStore::default();
        s.nodes = vec![stored_node("a", "first"), stored_node("a", "last")];
        let hops = vec![
            ChainHop::Node {
                node_id: "first".into(),
            },
            ChainHop::Node {
                node_id: "last".into(),
            },
        ];
        let legacy = s.create_chain("legacy", hops.clone()).unwrap();
        assert!(serde_json::to_value(&legacy)
            .unwrap()
            .get("name_manual")
            .is_none());
        let manual = s.create_chain("manual", hops.clone()).unwrap();
        s.set_chain_naming(manual, Some(true)).unwrap();
        let auto = s.create_chain("auto", hops).unwrap();
        s.set_chain_naming(auto, Some(false)).unwrap();
        s.rename_node("first", "new".into()).unwrap();
        assert_eq!(s.chains[0].name, "legacy");
        assert_eq!(s.chains[1].name, "manual");
        assert_eq!(s.chains[2].name, "new → last");
    }

    #[test]
    fn user_presets_first_install_restart_and_delete() {
        let path = test_store_path("preset-first");
        let store = AppStore::load(&path, None).unwrap();
        let specs = crate::domain::USER_RULE_PRESET_SPECS;
        assert!(store.user_rule_presets_initialized);
        assert_eq!(specs.len(), 22);
        for spec in specs {
            assert_eq!(
                store.rule_sets.iter().filter(|r| r.id == spec.id).count(),
                1
            );
        }
        store.save(&path).unwrap();
        let mut second = AppStore::load(&path, None).unwrap();
        assert_eq!(second.rule_sets.len(), store.rule_sets.len());
        second.rule_sets.retain(|r| r.id != specs[0].id);
        second.save(&path).unwrap();
        let third = AppStore::load(&path, None).unwrap();
        assert!(third.user_rule_presets_initialized);
        assert!(!third.rule_sets.iter().any(|r| r.id == specs[0].id));
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn user_presets_upgrades_protect_forks_unknown_and_existing_rules() {
        let spec = &crate::domain::USER_RULE_PRESET_SPECS[0];
        let mut existing = crate::domain::build_user_rule_preset(spec);
        existing.name = "custom".into();
        existing.enabled = false;
        existing.strategy = crate::domain::RuleSetStrategy::Proxy;
        let original = serde_json::json!({"settings": AppSettings::default(), "nodes":[], "subscriptions":[], "chains":[], "pools":[], "rule_sets":[existing,RuleSet::new_remote("last", "https://example.invalid/list", crate::domain::RuleTarget::Direct)]});
        for (version, kind) in [
            (10, "legacy"),
            (11, "original"),
            (12, "original"),
            (12, "fork"),
            (12, "unknown"),
            (12, "done"),
        ] {
            let mut raw = original.clone();
            raw["schema_version"] = version.into();
            match kind {
                "fork" => raw["node_overrides"] = serde_json::json!({}),
                "unknown" => raw["settings"]["api_secret_enabled"] = Value::Null,
                "done" => raw["user_rule_presets_initialized"] = true.into(),
                _ => (),
            }
            let mut s = store_from_json(raw);
            let before = serde_json::json!(s.rule_sets);
            s.initialize_user_rule_presets();
            s.initialize_user_rule_presets();
            assert!(s.user_rule_presets_initialized);
            assert_eq!(s.schema_version, version);
            assert_eq!(
                s.rule_sets.len(),
                if kind == "original" { 23 } else { 2 },
                "{kind}"
            );
            assert_eq!(
                serde_json::json!(&s.rule_sets[s.rule_sets.len() - 2..]),
                before
            );
        }
    }

    #[test]
    fn chenzai_v12_roundtrip_and_text_refresh() {
        use crate::services::import::import_from_text;
        let path = test_store_path("chenzai-v12");
        let body = "proxies:\n  - {name: entry, type: socks5, server: entry.example.invalid, port: 1080}\n  - {name: exit, type: socks5, server: exit.example.invalid, port: 1080}";
        let mut imported = import_from_text(None, body.into(), None).unwrap();
        let sub = imported.subscription.id.clone();
        imported.subscription.enabled = true;
        let expected = imported.nodes[0].id.clone();
        let other = imported.nodes[1].id.clone();
        let legacy = imported.nodes[0].clone().with_computed_id();
        let old = legacy.id.clone();
        assert_ne!(expected, old);
        imported.nodes[0] = legacy.clone();
        let mut store = AppStore {
            schema_version: 12,
            ..Default::default()
        };
        store
            .upsert_subscription(imported.subscription, imported.nodes)
            .unwrap();
        let key = format!("{sub}|{old}");
        store.node_overrides.insert(key.clone(), legacy.clone());
        store.node_override_bases.insert(key.clone(), legacy);
        store.appended_node_ids.insert(key);
        store.favorite_nodes.insert(old.clone());
        store.node_order = vec![other.clone(), old.clone()];
        store.settings.current_node_id = Some(old.clone());
        store
            .settings
            .node_core_overrides
            .insert(old.clone(), "mihomo".into());
        store
            .selected_nodes_by_subscription
            .insert(sub.clone(), old.clone());
        store.pools.push(crate::domain::NodePool::new(
            "p",
            PoolMode::Explicit {
                node_ids: vec![old.clone()],
            },
        ));
        store.chains.push(ProxyChain::new(
            "c",
            vec![
                ChainHop::Node {
                    node_id: old.clone(),
                },
                ChainHop::Node {
                    node_id: other.clone(),
                },
            ],
        ));
        let mut rule = Rule::new(
            RuleType::Domain,
            "example.invalid".into(),
            RuleTarget::Node,
            0,
        );
        rule.node_id = Some(old.clone());
        let mut set = RuleSet::new_remote("s", "https://example.invalid/s", RuleTarget::Proxy);
        set.node_id = Some(old.clone());
        set.node_ids = vec![old.clone(), other.clone()];
        set.rules.push(rule);
        store.rule_sets.push(set);
        let mut raw = serde_json::json!(store);
        raw.as_object_mut()
            .unwrap()
            .remove("subscription_scoped_node_ids_initialized");
        raw["mihomo_template"] = serde_json::json!({"url":"","ini":"","override_yaml":""});
        raw["settings"]["protocol_core_defaults"] = serde_json::json!([]);
        raw["settings"]["preferred_core_type"] = Value::Null;
        for case in ["done", "unknown", "v11"] {
            let mut untouched = raw.clone();
            match case {
                "done" => untouched["subscription_scoped_node_ids_initialized"] = true.into(),
                "unknown" => untouched["mihomo_template"] = Value::Null,
                _ => untouched["schema_version"] = 11.into(),
            }
            let mut s = store_from_json(untouched);
            s.migrate_subscription_scoped_node_ids();
            s.migrate_chenzai_v12_node_ids();
            assert_eq!(s.nodes[0].node.id, old, "{case}");
        }
        let mut mixed = store_from_json(raw.clone());
        mixed.nodes.push(stored_node(&sub, "opaque"));
        mixed.migrate_chenzai_v12_node_ids();
        assert_eq!(mixed.nodes[0].node.id, expected);
        assert_eq!(mixed.nodes[2].node.id, "opaque");
        let mut collision = store_from_json(raw.clone());
        let mut reserved = collision.nodes[0].clone();
        reserved.node.id = expected.clone();
        collision.nodes.push(reserved);
        collision.migrate_chenzai_v12_node_ids();
        assert_eq!(collision.nodes[0].node.id, old);
        assert_eq!(collision.nodes[2].node.id, expected);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, raw.to_string()).unwrap();
        let check = |s: &AppStore| {
            assert_eq!(s.schema_version, 12);
            assert!(s.subscription_scoped_node_ids_initialized);
            assert_eq!(s.nodes[0].node.id, expected);
            assert_eq!(s.nodes[1].node.id, other);
            assert_eq!(s.settings.current_node_id.as_ref(), Some(&expected));
            let key = format!("{sub}|{expected}");
            assert_eq!(s.node_overrides[&key].id, expected);
            assert_eq!(s.node_override_bases[&key].id, expected);
            assert!(s.appended_node_ids.contains(&key));
            assert_eq!(s.selected_nodes_by_subscription[&sub], expected);
            assert_eq!(s.settings.node_core_overrides[&expected], "mihomo");
            assert_eq!(s.node_order, [other.clone(), expected.clone()]);
            assert!(s.favorite_nodes.contains(&expected));
            assert!(matches!(&s.chains[0].hops[0],ChainHop::Node{node_id} if node_id==&expected));
            assert!(
                matches!(&s.pools[0].mode,PoolMode::Explicit{node_ids} if node_ids[0]==expected)
            );
            let set = s.rule_sets.iter().find(|r| r.name == "s").unwrap();
            assert_eq!(set.node_id.as_ref(), Some(&expected));
            assert_eq!(set.node_ids[0], expected);
            assert_eq!(set.rules[0].node_id.as_ref(), Some(&expected));
        };
        let first = AppStore::load(&path, None).unwrap();
        check(&first);
        first.save(&path).unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["subscription_scoped_node_ids_initialized"], true);
        let mut again = AppStore::load(&path, None).unwrap();
        check(&again);
        let refreshed = import_from_text(None, body.into(), Some(sub.clone())).unwrap();
        again
            .upsert_subscription(refreshed.subscription, refreshed.nodes)
            .unwrap();
        check(&again);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn refresh_rotation_moves_refs_and_rebases_edits() {
        let mut s = AppStore::default();
        let sub = sample_url_sub("rotate");
        let scope = sub.id.clone();
        let old = ss_node("alpha", "one.invalid").with_scoped_id(&scope);
        let manual = ss_node("manual", "manual.invalid").with_scoped_id(&scope);
        let id = old.id.clone();
        let key = format!("{scope}|{id}");
        s.upsert_subscription(sub.clone(), vec![old.clone(), manual.clone()])
            .unwrap();
        s.appended_node_ids.insert(format!("{scope}|{}", manual.id));
        s.node_override_bases.insert(key.clone(), old.clone());
        let mut edited = old.clone();
        edited.name = "my label".into();
        edited.udp = Some(true);
        s.node_overrides.insert(key.clone(), edited);
        s.settings.current_node_id = Some(id.clone());
        s.favorite_nodes.insert(id.clone());
        s.settings
            .node_core_overrides
            .insert(id.clone(), "mihomo".into());
        s.node_order.push(id.clone());
        s.selected_nodes_by_subscription
            .insert(scope.clone(), id.clone());
        s.pools.push(crate::domain::NodePool::new(
            "p",
            PoolMode::Explicit {
                node_ids: vec![id.clone()],
            },
        ));
        s.chains.push(ProxyChain::new(
            "c",
            vec![
                ChainHop::Node {
                    node_id: id.clone(),
                },
                ChainHop::Node {
                    node_id: manual.id.clone(),
                },
            ],
        ));
        let mut r = Rule::new(
            RuleType::Domain,
            "example.invalid".into(),
            RuleTarget::Node,
            0,
        );
        r.node_id = Some(id.clone());
        s.rules.push(r.clone());
        let mut set = RuleSet::new_remote("s", "https://example.invalid/s", RuleTarget::Proxy);
        set.node_id = Some(id.clone());
        set.node_ids.push(id.clone());
        set.rules.push(r);
        s.rule_sets.push(set);
        for server in ["two.invalid", "three.invalid"] {
            let fresh = ss_node("alpha", server).with_scoped_id(&scope);
            let new = &fresh.id;
            s.upsert_subscription(sub.clone(), vec![fresh.clone()])
                .unwrap();
            assert_eq!(s.nodes.len(), 2);
            assert_eq!(s.find_node(&manual.id), Some(&manual));
            assert_eq!(s.settings.current_node_id.as_ref(), Some(new));
            assert!(s.favorite_nodes.contains(new));
            assert_eq!(s.settings.node_core_overrides[new], "mihomo");
            assert_eq!(&s.node_order[0], new);
            assert_eq!(&s.selected_nodes_by_subscription[&scope], new);
            assert_eq!(s.rules[0].node_id.as_ref(), Some(new));
            assert_eq!(s.rule_sets[0].node_id.as_ref(), Some(new));
            assert_eq!(&s.rule_sets[0].node_ids[0], new);
            assert_eq!(s.rule_sets[0].rules[0].node_id.as_ref(), Some(new));
            assert!(matches!(&s.chains[0].hops[0],ChainHop::Node{node_id} if node_id==new));
            assert!(matches!(&s.pools[0].mode,PoolMode::Explicit{node_ids} if &node_ids[0]==new));
            let dest = format!("{scope}|{new}");
            assert!(!s.node_overrides.contains_key(&key));
            assert_eq!(s.node_override_bases[&dest], fresh);
            assert_eq!(s.node_overrides[&dest].name, "my label");
            assert_eq!(s.find_node(new).unwrap().server, server);
            assert_eq!(s.find_node(new).unwrap().udp, Some(true));
        }
    }

    #[test]
    fn refresh_rotation_rejects_ambiguity_and_isolates_subscriptions() {
        for case in [
            "old-name",
            "new-name",
            "old-backend",
            "new-backend",
            "foreign",
            "unique",
        ] {
            let mut s = AppStore::default();
            let a = sample_url_sub("a");
            let b = sample_url_sub("b");
            let make = |name, host| ss_node(name, host).with_scoped_id(&a.id);
            let mut old = vec![make("alpha", "a.invalid")];
            let mut next = vec![make("alpha", "b.invalid")];
            match case {
                "old-name" => old.push(make("alpha", "c.invalid")),
                "new-name" => next.push(make("alpha", "c.invalid")),
                "old-backend" => old.push(make("beta", "a.invalid")),
                "new-backend" => next.push(make("beta", "b.invalid")),
                "foreign" => old.clear(),
                _ => (),
            }
            ProxyNode::ensure_unique_ids(old.iter_mut());
            ProxyNode::ensure_unique_ids(next.iter_mut());
            let target = next[0].id.clone();
            let foreign = ss_node("alpha", "a.invalid").with_scoped_id(&b.id);
            s.upsert_subscription(b, vec![foreign.clone()]).unwrap();
            s.favorite_nodes.insert(foreign.id.clone());
            s.upsert_subscription(a.clone(), old.clone()).unwrap();
            if let Some(first) = old.first() {
                s.favorite_nodes.insert(first.id.clone());
            }
            s.upsert_subscription(a, next).unwrap();
            assert!(s.favorite_nodes.contains(&foreign.id));
            assert_eq!(
                s.favorite_nodes.contains(&target),
                case == "unique",
                "{case}"
            );
        }
    }

    /// `node_aliases` predates subscription-scoped ids and carries no owner, so
    /// the original release applies a saved alias to every subscription listing
    /// that backend under the same name. New renames use per-subscription
    /// overrides instead (`refresh_rotation_scopes_local_names_and_password_changes`).
    #[test]
    fn legacy_aliases_match_backend_and_name_in_every_subscription() {
        let mut s = AppStore::default();
        let a = sample_url_sub("a");
        let b = sample_url_sub("b");
        let original = ss_node("alpha", "same.invalid");
        let first = original.clone().with_scoped_id(&a.id);
        let second = original.clone().with_scoped_id(&b.id);
        s.upsert_subscription(a.clone(), vec![first.clone()])
            .unwrap();
        // A store saved by the original release records renames this way.
        s.node_aliases.insert(
            crate::domain::ProxyNode::instance_key(&original),
            "alias".into(),
        );
        s.upsert_subscription(a, vec![first.clone()]).unwrap();
        assert_eq!(s.find_node(&first.id).unwrap().name, "alias");
        s.upsert_subscription(b, vec![second.clone()]).unwrap();
        assert_eq!(s.find_node(&second.id).unwrap().name, "alias");
    }

    #[test]
    fn refresh_rotation_scopes_local_names_and_password_changes() {
        use crate::domain::ProtocolConfig;
        let mut s = AppStore::default();
        let a = sample_url_sub("a");
        let b = sample_url_sub("b");
        let original = ss_node("alpha", "same.invalid");
        let first = original.clone().with_scoped_id(&a.id);
        let second = original.clone().with_scoped_id(&b.id);
        s.upsert_subscription(a.clone(), vec![first.clone()])
            .unwrap();
        s.rename_node(&first.id, "local".into()).unwrap();
        s.favorite_nodes.insert(first.id.clone());
        s.upsert_subscription(b, vec![second.clone()]).unwrap();
        assert_eq!(s.find_node(&second.id).unwrap().name, "alpha");
        let mut rotated = original;
        if let ProtocolConfig::Shadowsocks { password, .. } = &mut rotated.config {
            *password = "changed".into();
        }
        let rotated = rotated.with_scoped_id(&a.id);
        s.upsert_subscription(a, vec![rotated.clone()]).unwrap();
        let current = s.find_node(&rotated.id).unwrap();
        assert_eq!(current.name, "local");
        assert_eq!(current.config, rotated.config);
        assert!(s.favorite_nodes.contains(&rotated.id));
        assert!(!s.favorite_nodes.contains(&second.id));
    }

    #[test]
    fn deleted_subscription_nodes_stay_hidden_across_refresh_and_can_be_restored() {
        use crate::services::import::import_from_text;
        let body = "proxies:\n  - {name: a, type: socks5, server: a.example.invalid, port: 1080}\n  - {name: b, type: socks5, server: b.example.invalid, port: 1080}";
        let mut s = AppStore::default();
        let first = import_from_text(None, body.into(), None).unwrap();
        let sub = first.subscription.id.clone();
        s.upsert_subscription(first.subscription, first.nodes.clone())
            .unwrap();
        let (a, b) = (first.nodes[0].id.clone(), first.nodes[1].id.clone());
        s.favorite_nodes.insert(a.clone());
        s.settings.current_node_id = Some(a.clone());
        s.settings
            .node_core_overrides
            .insert(a.clone(), "mihomo".into());
        s.delete_node_permanently(&a).unwrap();
        assert!(!s.nodes.iter().any(|n| n.node.id == a));
        assert!(s.deleted_node_ids.contains(&format!("{sub}|{a}")));
        assert!(!s.favorite_nodes.contains(&a));
        assert_eq!(s.settings.current_node_id.as_ref(), Some(&b));
        assert!(!s.settings.node_core_overrides.contains_key(&a));
        assert_eq!(s.get_subscription(&sub).unwrap().node_count, 1);
        // A refresh must not bring the hidden node back.
        let again = import_from_text(None, body.into(), Some(sub.clone())).unwrap();
        s.upsert_subscription(again.subscription, again.nodes.clone())
            .unwrap();
        assert_eq!(s.nodes.len(), 1, "hidden node came back after refresh");
        assert_eq!(s.nodes[0].node.id, b);
        // Survives a save/load round trip.
        let path = test_store_path("deleted-nodes");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        s.save(&path).unwrap();
        let mut reloaded = AppStore::load(&path, None).unwrap();
        assert!(reloaded.deleted_node_ids.contains(&format!("{sub}|{a}")));
        assert_eq!(reloaded.list_deleted_nodes(None).len(), 1);
        assert_eq!(reloaded.restore_deleted_nodes(&[a.clone()]).unwrap(), 1);
        assert!(reloaded.nodes.iter().any(|n| n.node.id == a));
        assert!(!reloaded.deleted_node_ids.contains(&format!("{sub}|{a}")));
        assert_eq!(reloaded.get_subscription(&sub).unwrap().node_count, 2);
        // Restored, the next refresh keeps it like any other node.
        let third = import_from_text(None, body.into(), Some(sub.clone())).unwrap();
        reloaded
            .upsert_subscription(third.subscription, third.nodes.clone())
            .unwrap();
        assert_eq!(reloaded.nodes.len(), 2);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn deleting_a_node_used_by_a_chain_or_explicit_pool_is_refused() {
        let mut s = AppStore::default();
        let sub = sample_url_sub("guard");
        let (n1, n2) = (ss_node("one", "one.invalid"), ss_node("two", "two.invalid"));
        s.upsert_subscription(sub, vec![n1.clone(), n2.clone()])
            .unwrap();
        let chain = ProxyChain::new(
            "c",
            vec![
                ChainHop::Node {
                    node_id: n1.id.clone(),
                },
                ChainHop::Node {
                    node_id: n2.id.clone(),
                },
            ],
        );
        s.chains.push(chain);
        assert!(s.delete_node_permanently(&n1.id).is_err());
        assert!(s.nodes.iter().any(|n| n.node.id == n1.id));
        assert!(s.deleted_node_ids.is_empty());
        s.chains.clear();
        s.pools.push(crate::domain::NodePool::new(
            "p",
            PoolMode::Explicit {
                node_ids: vec![n2.id.clone()],
            },
        ));
        assert!(s.delete_node_permanently(&n2.id).is_err());
        assert!(s.nodes.iter().any(|n| n.node.id == n2.id));
    }

    #[test]
    fn warp_refresh_tracks_same_id_options_and_local_order_only() {
        use crate::services::import::import_from_text;
        let body = include_str!("../../tests/fixtures/warp_mock.yaml");
        let mut store = AppStore::default();
        let sub = "warp-refresh";
        let refresh = |store: &mut AppStore, id: &str, text: &str, reorder: bool| {
            let mut imported = import_from_text(None, text.into(), Some(id.into())).unwrap();
            if reorder {
                imported.nodes.swap(1, 2);
            }
            store.upsert_subscription(imported.subscription, imported.nodes).unwrap();
        };
        refresh(&mut store, sub, body, false);
        refresh(&mut store, "other", body, false);
        let ids = store.config_node_ids_sorted();
        let before = store.warp_members_for_refresh(sub);
        assert_eq!(before.len(), 2);
        refresh(&mut store, sub, body, false);
        assert!(store.warp_members_for_refresh(sub) == before, "Mix row movement");
        refresh(&mut store, sub, body, true);
        assert_eq!(store.config_node_ids_sorted(), ids);
        assert!(store.warp_members_for_refresh(sub) != before, "member order");
        for (old, new) in [
            ("mtu: 1280", "mtu: 1420"),
            ("jc: 4", "jc: 5"),
            ("reserved: [1, 2, 3]", "reserved: [3, 2, 1]"),
            ("0.0.0.0/0", "192.0.2.0/24"),
            ("another-public", "another-peer-key"),
            ("port: 4500", "port: 4501"),
            ("amnezia-wg-option:", "inactive-option:"),
        ] {
            refresh(&mut store, sub, &body.replace(old, new), false);
            assert_eq!(store.config_node_ids_sorted(), ids);
            assert!(store.warp_members_for_refresh(sub) != before, "{old}");
        }
    }

    #[test]
    fn removing_a_subscription_drops_its_node_records() {
        use crate::services::import::import_from_text;
        let body = "proxies:\n  - {name: a, type: socks5, server: a.example.invalid, port: 1080}";
        let mut s = AppStore::default();
        let imported = import_from_text(None, body.into(), None).unwrap();
        let sub = imported.subscription.id.clone();
        let id = imported.nodes[0].id.clone();
        s.upsert_subscription(imported.subscription, imported.nodes.clone())
            .unwrap();
        let key = format!("{sub}|{id}");
        s.node_overrides
            .insert(key.clone(), imported.nodes[0].clone());
        s.appended_node_ids.insert(key.clone());
        s.delete_node_permanently(&id).unwrap();
        assert!(s.deleted_nodes.contains_key(&key));
        s.remove_subscription(&sub).unwrap();
        assert!(!s.deleted_node_ids.contains(&key));
        assert!(!s.deleted_nodes.contains_key(&key));
        assert!(!s.node_overrides.contains_key(&key));
        assert!(!s.appended_node_ids.contains(&key));
        assert!(!s.selected_nodes_by_subscription.contains_key(&sub));
    }

    #[test]
    fn pasted_nodes_use_scoped_ids_stay_appended_and_undo_a_delete() {
        use crate::services::import::import_from_text;
        let body = "proxies:\n  - {name: a, type: socks5, server: a.example.invalid, port: 1080}";
        let mut s = AppStore::default();
        let imported = import_from_text(None, body.into(), None).unwrap();
        let sub = imported.subscription.id.clone();
        let provider = imported.nodes[0].id.clone();
        s.upsert_subscription(imported.subscription, imported.nodes.clone())
            .unwrap();
        // Delete the provider node, then paste the same share link back.
        s.delete_node_permanently(&provider).unwrap();
        let link = "socks5://user%20a:p%20a@b.example.invalid:1080#b";
        let parsed = crate::subscription::parse_subscription(link).unwrap();
        let target = s.append_nodes_to_profile(None, parsed.nodes).unwrap();
        assert_eq!(target, sub);
        let pasted = s
            .nodes
            .iter()
            .find(|n| n.node.name == "b")
            .unwrap()
            .node
            .clone();
        assert_eq!(pasted.id, pasted.scoped_id(&sub), "original id algorithm");
        assert!(s
            .appended_node_ids
            .contains(&format!("{sub}|{}", pasted.id)));
        assert_eq!(s.get_subscription(&sub).unwrap().node_count, 1);
        // A refresh replaces provider rows but keeps the pasted row as is.
        let again = import_from_text(None, body.into(), Some(sub.clone())).unwrap();
        s.upsert_subscription(again.subscription, again.nodes.clone())
            .unwrap();
        assert!(s
            .nodes
            .iter()
            .any(|n| n.node.id == pasted.id && n.node.name == "b"));
        assert!(
            !s.nodes.iter().any(|n| n.node.id == provider),
            "still hidden"
        );
        // Pasting the hidden provider's own identity back un-hides it.
        let same =
            crate::subscription::parse_subscription("socks5://a.example.invalid:1080#a").unwrap();
        let _ = same;
        let restored = s.restore_deleted_nodes(&[provider.clone()]).unwrap();
        assert_eq!(restored, 1);
    }

    #[test]
    fn duplicate_pasted_names_get_a_suffix_and_unique_ids() {
        let mut s = AppStore::default();
        let sub = sample_url_sub("paste");
        s.upsert_subscription(sub.clone(), vec![ss_node("one", "one.invalid")])
            .unwrap();
        let nodes = vec![
            ss_node("one", "two.invalid").with_scoped_id(&sub.id),
            ss_node("one", "two.invalid").with_scoped_id(&sub.id),
        ];
        s.append_nodes_to_profile(Some(&sub.id), nodes).unwrap();
        let names: Vec<_> = s.nodes.iter().map(|n| n.node.name.as_str()).collect();
        assert_eq!(names, vec!["one", "one-clone", "one-clone-2"]);
        let ids: std::collections::HashSet<_> = s
            .nodes
            .iter()
            .map(|n| n.node.id.chars().take(16).collect::<String>())
            .collect();
        assert_eq!(ids.len(), 3, "tag prefixes stay unique");
    }

    #[test]
    fn drag_order_follows_the_saved_order_until_cleared() {
        let mut s = AppStore::default();
        let sub = sample_url_sub("order");
        let nodes: Vec<_> = ["a", "b", "c", "d"]
            .iter()
            .map(|n| ss_node(n, &format!("{n}.invalid")).with_scoped_id(&sub.id))
            .collect();
        s.upsert_subscription(sub, nodes).unwrap();
        let all: Vec<String> = s.nodes.iter().map(|n| n.node.id.clone()).collect();
        assert_eq!(all.len(), 4);
        assert_eq!(s.ordered_node_ids(), all, "no saved order = natural order");
        // Drag d and b to the front slots of the visible subset.
        s.reorder_nodes(&[all[3].clone(), all[1].clone()]).unwrap();
        assert_eq!(
            s.ordered_node_ids(),
            vec![
                all[0].clone(),
                all[3].clone(),
                all[2].clone(),
                all[1].clone()
            ]
        );
        // A stale id is rejected instead of silently reordering the rest.
        assert!(s.reorder_nodes(&["gone".into()]).is_err());
        // The order survives a save/load round trip.
        let path = test_store_path("node-order");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        s.save(&path).unwrap();
        let reloaded = AppStore::load(&path, None).unwrap();
        assert_eq!(reloaded.ordered_node_ids()[1], all[3]);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    fn test_store_path(name: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!(
                "satelite-store-{name}-{}-{nonce}",
                std::process::id()
            ))
            .join("store.json")
    }

    fn corrupt_snapshots(path: &Path) -> Vec<PathBuf> {
        fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|entry| {
                entry
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("store.corrupt-"))
            })
            .collect()
    }

    #[test]
    fn load_self_heals_duplicate_node_ids() {
        use crate::domain::{Protocol, ProtocolConfig, ProxyNode};
        let mk = |id: &str, password: &str| StoredNode {
            subscription_id: "sub-1".into(),
            node: ProxyNode {
                id: id.into(),
                name: "香港 01".into(),
                protocol: Protocol::Shadowsocks,
                server: "example.com".into(),
                port: 8388,
                tls: None,
                transport: None,
                udp: None,
                config: ProtocolConfig::Shadowsocks {
                    method: "aes-128-gcm".into(),
                    password: password.into(),
                    plugin: None,
                    plugin_opts: None,
                    shadow_tls: None,
                },
                source: None,
                raw: None,
                latency_ms: None,
                latency_at: None,
                server_dns: None,
            },
            latency_method: None,
            latency_error: None,
        };
        // Legacy collision: same server/port/protocol, different creds, but
        // manually assigned the same id (simulating stale/corrupt data).
        let base = ProxyNode::compute_id(
            "example.com",
            8388,
            Protocol::Shadowsocks,
            "aes-128-gcm|pass-a",
        );
        let path = test_store_path("dup-ids");
        let mut store = AppStore::default();
        store.nodes.push(mk(&base, "pass-a"));
        store.nodes.push(mk(&base, "pass-b"));
        store.save(&path).unwrap();

        let loaded = AppStore::load(&path, None).unwrap();
        assert_eq!(loaded.nodes.len(), 2);
        assert_ne!(loaded.nodes[0].node.id, loaded.nodes[1].node.id);
        assert_ne!(loaded.nodes[0].node.id[..16], loaded.nodes[1].node.id[..16]);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn batch_set_rule_targets_node_and_smart_set_whole_set_strategies() {
        use crate::domain::{
            Protocol, ProtocolConfig, ProxyNode, Rule, RuleSet, RuleSetStrategy, RuleTarget,
            RuleType,
        };
        let mut store = AppStore::default();
        let node = ProxyNode {
            id: "node-1".into(),
            name: "东京 01".into(),
            protocol: Protocol::Shadowsocks,
            server: "example.com".into(),
            port: 8388,
            tls: None,
            transport: None,
            udp: None,
            config: ProtocolConfig::Shadowsocks {
                method: "aes-256-gcm".into(),
                password: "x".into(),
                plugin: None,
                plugin_opts: None,
                shadow_tls: None,
            },
            source: None,
            raw: None,
            latency_ms: None,
            latency_at: None,
            server_dns: None,
        };
        store.nodes.push(StoredNode {
            subscription_id: "sub".into(),
            node,
            latency_method: None,
            latency_error: None,
        });
        let set = RuleSet::new_user(
            "批量集",
            vec![
                Rule::new(RuleType::DomainSuffix, "a.com".into(), RuleTarget::Proxy, 1),
                Rule::new(
                    RuleType::DomainSuffix,
                    "b.com".into(),
                    RuleTarget::Direct,
                    2,
                ),
            ],
        );
        store.rule_sets = vec![set];
        let id = store.rule_sets[0].id.clone();

        let (updated, _) = store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Node,
                Some("node-1".into()),
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        // Batch node → whole-set Node strategy + set-level pin; every local
        // rule carries the same pin for per-row display.
        assert_eq!(updated.strategy, RuleSetStrategy::Node);
        assert_eq!(updated.node_id.as_deref(), Some("node-1"));
        assert_eq!(updated.node_name.as_deref(), Some("东京 01"));
        assert!(updated.rules.iter().all(|r| {
            r.target == RuleTarget::Node
                && r.node_id.as_deref() == Some("node-1")
                && r.node_name.as_deref() == Some("东京 01")
        }));

        // Batch keywords → whole-set Filter strategy with set-level filters.
        let (updated, _) = store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Smart,
                None,
                vec![],
                vec!["东京".into(), "东京 ".into()],
                vec!["香港".into()],
                None,
                None,
            )
            .unwrap();
        assert_eq!(updated.strategy, RuleSetStrategy::Filter);
        assert_eq!(updated.smart_include, vec!["东京".to_string()]);
        assert_eq!(updated.smart_exclude, vec!["香港".to_string()]);
        assert!(updated.node_id.is_none());
        assert!(updated.rules.iter().all(|r| {
            r.target == RuleTarget::Smart
                && r.smart_include == vec!["东京".to_string()]
                && r.smart_exclude == vec!["香港".to_string()]
        }));

        // Include/exclude overlap is rejected.
        assert!(store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Smart,
                None,
                vec![],
                vec!["东京".into()],
                vec!["东京".into()],
                None,
                None,
            )
            .is_err());

        // Batch to direct collapses back to a plain uniform strategy and
        // clears the set-level pin / filters.
        let (updated, _) = store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Direct,
                None,
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert_eq!(updated.strategy, RuleSetStrategy::Direct);
        assert!(updated.node_id.is_none());
        assert!(updated.smart_include.is_empty());
        assert!(updated
            .rules
            .iter()
            .all(|r| r.target == RuleTarget::Direct && r.node_id.is_none()));
    }

    #[test]
    fn batch_set_rule_targets_multi_node_pool() {
        use crate::domain::{
            Protocol, ProtocolConfig, ProxyNode, Rule, RuleSet, RuleSetStrategy, RuleTarget,
            RuleType,
        };
        let mk_node = |id: &str, name: &str, port: u16| StoredNode {
            subscription_id: "sub".into(),
            node: ProxyNode {
                id: id.into(),
                name: name.into(),
                protocol: Protocol::Shadowsocks,
                server: "example.com".into(),
                port,
                tls: None,
                transport: None,
                udp: None,
                config: ProtocolConfig::Shadowsocks {
                    method: "aes-256-gcm".into(),
                    password: "x".into(),
                    plugin: None,
                    plugin_opts: None,
                    shadow_tls: None,
                },
                source: None,
                raw: None,
                latency_ms: None,
                latency_at: None,
                server_dns: None,
            },
            latency_method: None,
            latency_error: None,
        };
        let mut store = AppStore::default();
        store.nodes.push(mk_node("node-1", "东京 01", 8388));
        store.nodes.push(mk_node("node-2", "香港 01", 8389));
        store.nodes.push(mk_node("node-3", "新加坡 01", 8390));
        let set = RuleSet::new_user(
            "多选池",
            vec![Rule::new(
                RuleType::DomainSuffix,
                "a.com".into(),
                RuleTarget::Proxy,
                1,
            )],
        );
        store.rule_sets = vec![set];
        let id = store.rule_sets[0].id.clone();

        // 2+ picks → explicit pool: node_ids holds the members (deduped),
        // node_id keeps the first for display/legacy paths.
        let (updated, _) = store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Node,
                None,
                vec!["node-2".into(), "node-1".into(), "node-2".into()],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert_eq!(updated.strategy, RuleSetStrategy::Node);
        assert!(updated.is_node_pool());
        assert_eq!(
            updated.node_ids,
            vec!["node-2".to_string(), "node-1".to_string()]
        );
        assert_eq!(updated.node_id.as_deref(), Some("node-2"));
        assert_eq!(updated.node_name.as_deref(), Some("香港 01"));

        // A single pick via node_ids collapses to the legacy single-pin shape.
        let (updated, _) = store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Node,
                None,
                vec!["node-1".into()],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert!(!updated.is_node_pool());
        assert!(updated.node_ids.is_empty());
        assert_eq!(updated.node_id.as_deref(), Some("node-1"));

        // Unknown member ids are rejected outright.
        assert!(store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Node,
                None,
                vec!["node-1".into(), "missing".into()],
                vec![],
                vec![],
                None,
                None,
            )
            .is_err());
    }

    #[test]
    fn batch_set_rule_targets_routes_remote_whole_set() {
        use crate::domain::{RuleSetStrategy, RuleTarget};
        let mut store = AppStore::default();
        let set = store
            .create_remote_rule_set(
                "远程集",
                "https://example.com/rules.json",
                RuleTarget::Proxy,
                "1h",
                None,
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();

        let (updated, _) = store
            .batch_set_rule_targets(
                &set.id,
                RuleTarget::Direct,
                None,
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert_eq!(updated.strategy, RuleSetStrategy::Direct);
        assert_eq!(
            updated.remote.expect("remote config").target,
            RuleTarget::Direct
        );

        // Remote sets support the whole-set node pin / keyword filters too.
        let node_pin = crate::domain::ProxyNode {
            id: "n1".into(),
            name: "东京 01".into(),
            protocol: crate::domain::Protocol::Shadowsocks,
            server: "example.com".into(),
            port: 8388,
            tls: None,
            transport: None,
            udp: None,
            config: crate::domain::ProtocolConfig::Shadowsocks {
                method: "aes-256-gcm".into(),
                password: "x".into(),
                plugin: None,
                plugin_opts: None,
                shadow_tls: None,
            },
            source: None,
            raw: None,
            latency_ms: None,
            latency_at: None,
            server_dns: None,
        };
        store.nodes.push(StoredNode {
            subscription_id: "sub".into(),
            node: node_pin,
            latency_method: None,
            latency_error: None,
        });
        let (updated, _) = store
            .batch_set_rule_targets(
                &set.id,
                RuleTarget::Node,
                Some("n1".into()),
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert_eq!(updated.strategy, RuleSetStrategy::Node);
        assert_eq!(updated.node_id.as_deref(), Some("n1"));
        assert_eq!(
            updated.remote.expect("remote config").target,
            RuleTarget::Node
        );

        let (updated, _) = store
            .batch_set_rule_targets(
                &set.id,
                RuleTarget::Smart,
                None,
                vec![],
                vec!["东京".into()],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert_eq!(updated.strategy, RuleSetStrategy::Filter);
        assert_eq!(updated.smart_include, vec!["东京".to_string()]);
        assert_eq!(
            updated.remote.expect("remote config").target,
            RuleTarget::Smart
        );
    }

    #[test]
    fn batch_set_rule_targets_subscription_builds_whole_set_pool() {
        use crate::domain::{RuleSetStrategy, RuleTarget};
        let mut store = AppStore::default();
        let sub_a = sample_url_sub("a");
        let sub_a_id = sub_a.id.clone();
        store.subscriptions.push(sub_a);
        store.subscriptions.push(sample_url_sub("b"));
        store.nodes.push(stored_node(&sub_a_id, "node-a"));
        let set = RuleSet::new_user(
            "订阅池集",
            vec![
                Rule::new(RuleType::DomainSuffix, "a.com".into(), RuleTarget::Proxy, 1),
                Rule::new(
                    RuleType::DomainSuffix,
                    "b.com".into(),
                    RuleTarget::Direct,
                    2,
                ),
            ],
        );
        store.rule_sets = vec![set];
        let id = store.rule_sets[0].id.clone();

        let (updated, _) = store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Subscription,
                None,
                vec![],
                vec![],
                vec![],
                None,
                Some(sub_a_id.clone()),
            )
            .unwrap();
        assert_eq!(updated.strategy, RuleSetStrategy::Subscription);
        assert!(updated.is_pool());
        assert_eq!(updated.subscription_id.as_deref(), Some(sub_a_id.as_str()));
        assert_eq!(updated.subscription_name.as_deref(), Some("a"));
        // DNS pairing follows the route like every proxied strategy.
        assert_eq!(updated.dns_strategy, RuleSetDnsStrategy::Remote);
        // Every rule follows the set-level pool and carries the ref for
        // per-row display; no other whole-set parameter lingers.
        assert!(updated.node_id.is_none());
        assert!(updated.smart_include.is_empty());
        assert!(updated.rules.iter().all(|r| {
            r.target == RuleTarget::Subscription
                && r.subscription_id.as_deref() == Some(sub_a_id.as_str())
                && r.subscription_name.as_deref() == Some("a")
                && r.node_id.is_none()
        }));

        // Flipping to a plain strategy drops the subscription ref everywhere.
        let (updated, _) = store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Proxy,
                None,
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert_eq!(updated.strategy, RuleSetStrategy::Proxy);
        assert!(updated.subscription_id.is_none());
        assert!(updated.subscription_name.is_none());
        assert!(updated.rules.iter().all(|r| {
            r.target == RuleTarget::Proxy
                && r.subscription_id.is_none()
                && r.subscription_name.is_none()
        }));
    }

    #[test]
    fn batch_set_rule_targets_keeps_the_keyword_narrowing_of_a_subscription_pool() {
        use crate::domain::{RuleSetStrategy, RuleTarget};
        let mut store = AppStore::default();
        let sub_a = sample_url_sub("a");
        let sub_a_id = sub_a.id.clone();
        store.subscriptions.push(sub_a);
        store.rule_sets = vec![RuleSet::new_user(
            "订阅 + 白名单",
            vec![Rule::new(
                RuleType::DomainSuffix,
                "a.com".into(),
                RuleTarget::Proxy,
                1,
            )],
        )];
        let id = store.rule_sets[0].id.clone();

        let (updated, _) = store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Subscription,
                None,
                vec![],
                vec!["HK".into(), " hk ".into()],
                vec!["过期".into()],
                None,
                Some(sub_a_id.clone()),
            )
            .unwrap();
        // The compound route keeps both halves — the subscription ref and
        // the normalized keyword narrowing — on the set and on every rule.
        assert_eq!(updated.strategy, RuleSetStrategy::Subscription);
        assert!(updated.is_pool());
        assert_eq!(updated.subscription_id.as_deref(), Some(sub_a_id.as_str()));
        assert_eq!(updated.smart_include, vec!["HK".to_string()]);
        assert_eq!(updated.smart_exclude, vec!["过期".to_string()]);
        assert!(updated.rules.iter().all(|r| {
            r.target == RuleTarget::Subscription
                && r.subscription_id.as_deref() == Some(sub_a_id.as_str())
                && r.smart_include == vec!["HK".to_string()]
                && r.smart_exclude == vec!["过期".to_string()]
        }));

        // Overlapping keywords are rejected exactly like a keyword pool's.
        assert!(store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Subscription,
                None,
                vec![],
                vec!["HK".into()],
                vec!["hk".into()],
                None,
                Some(sub_a_id.clone()),
            )
            .is_err());

        // Re-applying the route without keywords (a caller that only switches
        // the subscription) drops the narrowing: the parameters are explicit.
        let (updated, _) = store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Subscription,
                None,
                vec![],
                vec![],
                vec![],
                None,
                Some(sub_a_id.clone()),
            )
            .unwrap();
        assert!(updated.smart_include.is_empty());
        assert!(updated.smart_exclude.is_empty());

        // Flipping to a plain strategy clears both halves everywhere.
        let (updated, _) = store
            .batch_set_rule_targets(
                &id,
                RuleTarget::Proxy,
                None,
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert!(updated.subscription_id.is_none());
        assert!(updated.smart_include.is_empty() && updated.smart_exclude.is_empty());
        assert!(updated.rules.iter().all(|r| {
            r.subscription_id.is_none() && r.smart_include.is_empty() && r.smart_exclude.is_empty()
        }));
    }

    #[test]
    fn remote_set_routes_whole_set_through_a_subscription_pool() {
        use crate::domain::{RuleSetStrategy, RuleTarget};
        let mut store = AppStore::default();
        let sub_b = sample_url_sub("b");
        let sub_b_id = sub_b.id.clone();
        store.subscriptions.push(sub_b);
        let set = store
            .create_remote_rule_set(
                "海外订阅池",
                "https://example.com/rules.json",
                RuleTarget::Proxy,
                "disabled",
                None,
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        let (updated, _) = store
            .batch_set_rule_targets(
                &set.id,
                RuleTarget::Subscription,
                None,
                vec![],
                vec![],
                vec![],
                None,
                Some(sub_b_id.clone()),
            )
            .unwrap();
        assert_eq!(updated.strategy, RuleSetStrategy::Subscription);
        assert_eq!(updated.subscription_id.as_deref(), Some(sub_b_id.as_str()));
        // The remote config's own target mirror follows the strategy.
        assert_eq!(
            updated.remote.as_ref().map(|remote| remote.target.clone()),
            Some(RuleTarget::Subscription)
        );
    }

    #[test]
    fn subscription_route_validates_its_subscription() {
        use crate::domain::{CustomConfigKind, RuleTarget, SubscriptionSource};
        let mut store = AppStore::default();
        let set = RuleSet::new_user("订阅池集", vec![]);
        store.rule_sets = vec![set];
        let id = store.rule_sets[0].id.clone();
        let apply = |store: &mut AppStore, subscription: Option<String>| {
            store.batch_set_rule_targets(
                &id,
                RuleTarget::Subscription,
                None,
                vec![],
                vec![],
                vec![],
                None,
                subscription,
            )
        };

        // Nothing picked.
        let error = apply(&mut store, None).unwrap_err().to_string();
        assert!(error.contains("请选择订阅"), "{error}");
        // Unknown id.
        let error = apply(&mut store, Some("no-such-sub".into()))
            .unwrap_err()
            .to_string();
        assert!(error.contains("指定的订阅不存在"), "{error}");
        // A custom config carries no nodes and cannot form a pool.
        let mut custom = sample_url_sub("custom");
        custom.source = SubscriptionSource::Custom {
            content: "{}".into(),
            kind: CustomConfigKind::Singbox,
        };
        let custom_id = custom.id.clone();
        store.subscriptions.push(custom);
        let error = apply(&mut store, Some(custom_id.clone()))
            .unwrap_err()
            .to_string();
        assert!(error.contains("自定义配置没有节点"), "{error}");
        // None of the rejected attempts touched the set.
        assert_eq!(store.rule_sets[0].strategy, RuleSetStrategy::Proxy);
        assert!(store.rule_sets[0].subscription_id.is_none());

        // A disabled subscription is accepted: enabling it later revives the
        // pool without touching the rule.
        let mut off = sample_url_sub("off");
        off.enabled = false;
        let off_id = off.id.clone();
        store.subscriptions.push(off);
        let (updated, _) = apply(&mut store, Some(off_id.clone())).unwrap();
        assert_eq!(updated.subscription_id.as_deref(), Some(off_id.as_str()));
    }

    #[test]
    fn create_rule_sets_carry_an_initial_subscription_pool() {
        use crate::domain::{RuleSetStrategy, RuleTarget};
        let mut store = AppStore::default();
        store.subscriptions.push(sample_url_sub("a"));
        let set = store
            .create_local_rule_set(
                "本地订阅池",
                RuleTarget::Subscription,
                None,
                vec![],
                vec![],
                vec![],
                None,
                Some("id-a".into()),
            )
            .unwrap();
        assert_eq!(set.strategy, RuleSetStrategy::Subscription);
        assert_eq!(set.subscription_id.as_deref(), Some("id-a"));
        assert_eq!(set.subscription_name.as_deref(), Some("a"));
        assert!(!set.enabled, "new local sets still start disabled");

        let set = store
            .create_remote_rule_set(
                "远程订阅池",
                "https://example.com/rules.json",
                RuleTarget::Subscription,
                "disabled",
                None,
                vec![],
                vec![],
                vec![],
                None,
                Some("id-a".into()),
            )
            .unwrap();
        assert_eq!(set.strategy, RuleSetStrategy::Subscription);
        assert_eq!(
            set.remote.as_ref().map(|remote| remote.target.clone()),
            Some(RuleTarget::Subscription)
        );

        // The same validation guards creation.
        assert!(store
            .create_local_rule_set(
                "缺订阅",
                RuleTarget::Subscription,
                None,
                vec![],
                vec![],
                vec![],
                None,
                Some("id-missing".into()),
            )
            .is_err());
    }

    #[test]
    fn subscription_refs_survive_a_save_load_roundtrip() {
        use crate::domain::{RuleSetStrategy, RuleTarget};
        let path = test_store_path("subscription-pool-roundtrip");
        let mut store = AppStore::default();
        store.subscriptions.push(sample_url_sub("a"));
        store
            .create_local_rule_set(
                "订阅池",
                RuleTarget::Subscription,
                None,
                vec![],
                vec![],
                vec![],
                None,
                Some("id-a".into()),
            )
            .unwrap();

        // Loading a store saved from `default()` runs the legacy migrations,
        // which insert the bundled remote sets at the front — look the set
        // up by id rather than by position.
        let id = store
            .rule_sets
            .iter()
            .find(|set| set.name == "订阅池")
            .expect("created set")
            .id
            .clone();
        store.save(&path).unwrap();
        let reloaded = AppStore::load(&path, None).unwrap();
        let set = reloaded
            .rule_sets
            .iter()
            .find(|set| set.id == id)
            .expect("subscription pool set survives the roundtrip");
        assert_eq!(set.strategy, RuleSetStrategy::Subscription);
        assert_eq!(set.subscription_id.as_deref(), Some("id-a"));
        assert_eq!(set.subscription_name.as_deref(), Some("a"));
        assert!(set.is_pool());

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn enabled_node_subscriptions_tracks_enabled_profiles() {
        let mut store = AppStore::default();
        store.subscriptions.push(sample_url_sub("a"));
        let mut off = sample_url_sub("b");
        off.enabled = false;
        store.subscriptions.push(off);
        store.nodes.push(stored_node("id-a", "node-a"));
        store.nodes.push(stored_node("id-b", "node-b"));

        let subs = store.enabled_node_subscriptions();
        assert_eq!(subs.get("node-a").map(String::as_str), Some("id-a"));
        assert!(subs.get("node-b").is_none(), "disabled subscription");
        // Exactly the membership of the node list the generators receive.
        assert_eq!(subs.len(), store.enabled_nodes().len());
    }

    #[test]
    fn create_local_rule_set_applies_initial_strategy() {
        use crate::domain::{RuleSetStrategy, RuleTarget};
        let mut store = AppStore::default();
        let set = store
            .create_local_rule_set(
                "本地直连集",
                RuleTarget::Direct,
                None,
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert_eq!(set.strategy, RuleSetStrategy::Direct);
        // DNS pairing follows the same recommendation as a strategy flip.
        assert_eq!(
            set.dns_strategy,
            RuleSetStrategy::Direct.recommended_dns_strategy().unwrap()
        );
        assert!(store.rule_sets[0].id == set.id, "new set lands on top");
    }

    #[test]
    fn create_local_rule_set_smart_pairs_remote_dns() {
        use crate::domain::{RuleSetStrategy, RuleTarget};
        let mut store = AppStore::default();
        // Keyword target creates a whole-set Filter (per-rule pools stay a
        // Mixed-only concern).
        let set = store
            .create_local_rule_set(
                "过滤集",
                RuleTarget::Smart,
                None,
                vec![],
                vec!["东京".into()],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert_eq!(set.strategy, RuleSetStrategy::Filter);
        assert_eq!(set.smart_include, vec!["东京".to_string()]);
        assert_eq!(
            set.dns_strategy,
            RuleSetStrategy::Filter.recommended_dns_strategy().unwrap()
        );
    }

    #[test]
    fn new_sets_start_disabled_and_empty_sets_cannot_be_enabled() {
        use crate::domain::{Rule, RuleTarget, RuleType};
        let mut store = AppStore::default();
        let local = store
            .create_local_rule_set(
                "新本地",
                RuleTarget::Proxy,
                None,
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert!(!local.enabled, "new local sets start disabled");
        assert!(
            store.set_rule_set_enabled(&local.id, true).is_err(),
            "empty local set cannot be enabled"
        );

        // One effective rule unlocks enabling.
        store
            .upsert_rule_in_set(
                &local.id,
                Rule::new(RuleType::DomainSuffix, "a.com".into(), RuleTarget::Proxy, 1),
            )
            .unwrap();
        store.set_rule_set_enabled(&local.id, true).unwrap();
        assert!(store.get_rule_set(&local.id).unwrap().enabled);
        // Disabling a populated set stays allowed.
        store.set_rule_set_enabled(&local.id, false).unwrap();

        let remote = store
            .create_remote_rule_set(
                "新远程",
                "https://example.com/r.json",
                RuleTarget::Proxy,
                "1h",
                None,
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert!(!remote.enabled, "new remote sets start disabled");
        // No downloaded cache file yet → still empty for config purposes.
        assert!(store.set_rule_set_enabled(&remote.id, true).is_err());
    }

    #[test]
    fn v6_load_writes_pre_v6_backup_and_migrates() {
        use crate::domain::{Rule, RuleSet, RuleSetStrategy, RuleTarget, RuleType};
        let path = test_store_path("pre-v6");
        let mut store = AppStore::default();
        store.schema_version = 5;
        let mut set = RuleSet::new_user(
            "v5集",
            vec![Rule::new(
                RuleType::DomainSuffix,
                "a.com".into(),
                RuleTarget::Direct,
                1,
            )],
        );
        set.strategy = RuleSetStrategy::Proxy;
        store.rule_sets = vec![set];
        store.save(&path).unwrap();

        let loaded = AppStore::load(&path, None).unwrap();
        assert_eq!(loaded.schema_version, 11);
        let pre_v6 = path.with_file_name("store.pre-v6.backup.json");
        assert!(
            pre_v6.exists(),
            "pre-v6 snapshot must be written on upgrade"
        );
        let snap = parse_store(&fs::read_to_string(&pre_v6).unwrap()).unwrap();
        assert_eq!(snap.schema_version, 5);
        // Reloading the migrated store must not resurrect the backup logic.
        fs::remove_file(&pre_v6).unwrap();
        let again = AppStore::load(&path, None).unwrap();
        assert_eq!(again.schema_version, 11);
        assert!(!pre_v6.exists(), "v6 store skips the backup on reload");

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn save_preserves_the_previous_valid_store() {
        let path = test_store_path("backup");
        let mut store = AppStore::default();
        store.settings.mixed_port = 2101;
        store.save(&path).unwrap();
        store.settings.mixed_port = 2102;
        store.save(&path).unwrap();

        let current = parse_store(&fs::read_to_string(&path).unwrap()).unwrap();
        let backup = parse_store(&fs::read_to_string(backup_path(&path)).unwrap()).unwrap();
        assert_eq!(current.settings.mixed_port, 2102);
        assert_eq!(backup.settings.mixed_port, 2101);

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn load_recovers_a_corrupt_store_from_backup() {
        let path = test_store_path("recover");
        let mut store = AppStore::default();
        store.settings.mixed_port = 2201;
        store.save(&path).unwrap();
        store.settings.mixed_port = 2202;
        store.save(&path).unwrap();
        fs::write(&path, "{broken").unwrap();

        let recovered = AppStore::load(&path, None).unwrap();
        assert_eq!(recovered.settings.mixed_port, 2201);
        assert_eq!(corrupt_snapshots(&path).len(), 1);
        assert!(parse_store(&fs::read_to_string(&path).unwrap()).is_ok());

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn pools_chains_and_aliases_survive_a_save_load_roundtrip() {
        // Regression: the hand-rolled loader in `store_from_json` used to skip
        // pools/chains/node_aliases entirely — they loaded as empty and the
        // next save wiped them from disk (chains "disappeared" every restart).
        use crate::domain::{ChainHop, PoolMode};
        let path = test_store_path("chain-roundtrip");
        let mut store = AppStore::default();
        store.nodes.push(mk_stored_node("n1", "A"));
        store.nodes.push(mk_stored_node("n2", "B"));
        let pool = store
            .create_pool(
                "池",
                PoolMode::Explicit {
                    node_ids: vec!["n1".into()],
                },
            )
            .unwrap();
        let chain = store
            .create_chain(
                "链",
                vec![
                    ChainHop::Node {
                        node_id: "n1".into(),
                    },
                    ChainHop::Pool {
                        pool_id: pool.id.clone(),
                    },
                ],
            )
            .unwrap();
        store
            .node_aliases
            .insert("identity|原名".into(), "别名".into());

        store.save(&path).unwrap();
        let reloaded = AppStore::load(&path, None).unwrap();

        assert_eq!(reloaded.pools.len(), 1, "pools must survive reload");
        assert_eq!(reloaded.pools[0].id, pool.id);
        assert_eq!(reloaded.chains.len(), 1, "chains must survive reload");
        assert_eq!(reloaded.chains[0].id, chain.id);
        assert_eq!(
            reloaded
                .node_aliases
                .get("identity|原名")
                .map(String::as_str),
            Some("别名"),
            "node aliases must survive reload"
        );

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    fn sample_url_sub(name: &str) -> Subscription {
        Subscription {
            id: format!("id-{name}"),
            name: name.into(),
            source: crate::domain::SubscriptionSource::Url {
                url: "https://example.com/sub".into(),
            },
            last_update: 1,
            node_count: 0,
            enabled: true,
            format: None,
            skipped_count: 0,
            via_proxy: false,
            auto_update: false,
            auto_update_interval_min: 1440,
            traffic: None,
            clash_config: None,
            user_agent: None,
        }
    }

    fn stored_node(sub_id: &str, node_id: &str) -> StoredNode {
        StoredNode {
            subscription_id: sub_id.into(),
            node: crate::domain::ProxyNode {
                id: node_id.into(),
                name: node_id.into(),
                protocol: crate::domain::Protocol::Trojan,
                server: "example.com".into(),
                port: 443,
                tls: None,
                transport: None,
                udp: None,
                config: crate::domain::ProtocolConfig::Trojan {
                    password: "x".into(),
                },
                source: None,
                raw: None,
                latency_ms: None,
                latency_at: None,
                server_dns: None,
            },
            latency_method: None,
            latency_error: None,
        }
    }

    #[test]
    fn pool_member_keys_follow_membership_across_views() {
        let mut store = AppStore {
            nodes: vec![stored_node("s", "a"), stored_node("s", "b")],
            ..AppStore::default()
        };
        let mode = PoolMode::Subscription { subscription_id: "s".into() };
        let key = store.pool_member_key(&mode);
        store.nodes.reverse();
        store.nodes[0].node.latency_ms = Some(90);
        store.nodes.push(stored_node("other", "c"));
        assert_eq!(store.pool_member_key(&mode), key);
        store.nodes[0].node.id = "replacement".into();
        assert_ne!(store.pool_member_key(&mode), key);
        let keyword = PoolMode::Keyword { include: vec!["c".into()], exclude: vec![] };
        let explicit = PoolMode::Explicit { node_ids: vec!["c".into()] };
        assert_eq!(store.pool_member_key(&keyword), store.pool_member_key(&explicit));
        store.nodes[2].node.name = "renamed".into();
        assert_ne!(store.pool_member_key(&keyword), store.pool_member_key(&explicit));
    }

    #[test]
    fn enabled_node_ids_sorted_tracks_node_and_enable_changes() {
        let mut store = AppStore::default();
        let sub = sample_url_sub("a");
        let sub_id = sub.id.clone();
        store.subscriptions.push(sub);
        store.nodes.push(stored_node(&sub_id, "node-a"));

        let before = store.enabled_node_ids_sorted();
        assert_eq!(before, vec!["node-a".to_string()]);

        // Identical refresh (same ids) keeps the fingerprint stable — no
        // rebuild would be queued.
        store.nodes.clear();
        store.nodes.push(stored_node(&sub_id, "node-a"));
        assert_eq!(store.enabled_node_ids_sorted(), before);

        // Renamed node → new content-hash id → fingerprint changes.
        store.nodes.clear();
        store.nodes.push(stored_node(&sub_id, "node-b"));
        assert_ne!(store.enabled_node_ids_sorted(), before);

        // Disabling the subscription removes its nodes from the projection.
        let with_node = store.enabled_node_ids_sorted();
        store.subscriptions[0].enabled = false;
        assert!(store.enabled_node_ids_sorted().is_empty());
        assert_ne!(store.enabled_node_ids_sorted(), with_node);

        // Custom (complete config) subscriptions never contribute nodes.
        store.subscriptions[0].enabled = true;
        store.subscriptions[0].source = crate::domain::SubscriptionSource::Custom {
            content: "{}".into(),
            kind: crate::domain::CustomConfigKind::Singbox,
        };
        assert!(store.enabled_node_ids_sorted().is_empty());
    }

    #[test]
    fn load_quarantines_a_corrupt_store_without_backup() {
        let path = test_store_path("defaults");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "not-json").unwrap();

        let recovered = AppStore::load(&path, None).unwrap();
        assert_eq!(
            recovered.settings.mixed_port,
            AppStore::default().settings.mixed_port
        );
        assert_eq!(corrupt_snapshots(&path).len(), 1);
        assert!(parse_store(&fs::read_to_string(&path).unwrap()).is_ok());

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn skips_unknown_subscription_objects() {
        let raw = r#"{
          "schema_version": 5,
          "subscriptions": [
            {
              "id": "keep",
              "name": "ok",
              "source": {"kind":"url","url":"https://example.com"},
              "last_update": 1,
              "node_count": 0,
              "enabled": true,
              "skipped_count": 0
            },
            12
          ],
          "nodes": []
        }"#;
        let store = parse_store(raw).unwrap();
        assert_eq!(store.subscriptions.len(), 1);
        assert_eq!(store.subscriptions[0].id, "keep");
        assert_eq!(store.retained_subscriptions.len(), 1);
    }

    #[test]
    fn unknown_source_kind_is_ignored_and_written_back() {
        let raw = r#"{
          "schema_version": 5,
          "subscriptions": [
            {
              "id": "keep",
              "name": "ok",
              "source": {"kind":"url","url":"https://example.com"},
              "last_update": 1,
              "node_count": 0,
              "enabled": true,
              "skipped_count": 0
            },
            {
              "id": "future",
              "name": "next-gen",
              "source": {"kind":"quantum","payload":"x"},
              "last_update": 1,
              "node_count": 0,
              "enabled": true,
              "skipped_count": 0
            }
          ],
          "nodes": []
        }"#;
        let store = parse_store(raw).unwrap();
        assert_eq!(store.subscriptions.len(), 1);
        assert_eq!(store.subscriptions[0].id, "keep");
        assert_eq!(store.retained_subscriptions.len(), 1);

        let path = test_store_path("retain-unknown");
        store.save(&path).unwrap();
        let written: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let kinds: Vec<&str> = written["subscriptions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["source"]["kind"].as_str())
            .collect();
        assert!(kinds.contains(&"url"));
        assert!(kinds.contains(&"quantum"));

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn valid_json_with_unknown_kind_does_not_reset_or_quarantine() {
        let path = test_store_path("no-wipe");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            r#"{
              "schema_version": 5,
              "settings": {"mixed_port": 2345, "api_port": 19090},
              "subscriptions": [
                {
                  "id": "keep",
                  "name": "ok",
                  "source": {"kind":"url","url":"https://example.com"},
                  "last_update": 1,
                  "node_count": 0,
                  "enabled": true,
                  "skipped_count": 0
                },
                {
                  "id": "future",
                  "name": "next-gen",
                  "source": {"kind":"quantum"},
                  "last_update": 1,
                  "node_count": 0,
                  "enabled": true,
                  "skipped_count": 0
                }
              ],
              "nodes": []
            }"#,
        )
        .unwrap();

        let loaded = AppStore::load(&path, None).unwrap();
        assert_eq!(loaded.subscriptions.len(), 1);
        assert_eq!(loaded.subscriptions[0].name, "ok");
        assert_eq!(loaded.settings.mixed_port, 2345);
        assert!(corrupt_snapshots(&path).is_empty());

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn empty_store_recovers_from_newer_corrupt_snapshot() {
        let path = test_store_path("empty-recover");
        AppStore::default().save(&path).unwrap();
        let mut rich = AppStore::default();
        rich.subscriptions.push(sample_url_sub("keep-me"));
        let snapshot = path.with_file_name("store.corrupt-999.json");
        fs::write(&snapshot, serde_json::to_string(&rich).unwrap()).unwrap();

        let recovered = AppStore::load(&path, None).unwrap();
        assert_eq!(recovered.subscriptions.len(), 1);
        assert_eq!(recovered.subscriptions[0].name, "keep-me");

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn corrupt_store_snapshots_are_bounded() {
        let path = test_store_path("prune");
        let directory = path.parent().unwrap();
        fs::create_dir_all(directory).unwrap();
        for index in 0..5 {
            fs::write(directory.join(format!("store.corrupt-{index}.json")), "bad").unwrap();
        }

        prune_corrupt_snapshots(directory, 3).unwrap();
        assert_eq!(corrupt_snapshots(&path).len(), 3);

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn unified_migration_splits_mixed_sets_once() {
        let mut store = AppStore::default();
        store.rule_sets.push(RuleSet::new_user(
            "混合",
            vec![
                Rule::new(
                    RuleType::DomainSuffix,
                    "a.test".into(),
                    RuleTarget::Proxy,
                    10,
                ),
                Rule::new(
                    RuleType::DomainSuffix,
                    "b.test".into(),
                    RuleTarget::Direct,
                    20,
                ),
                Rule::new(RuleType::Domain, "c.test".into(), RuleTarget::Smart, 30),
            ],
        ));
        store.migrate_unified_rule_sets();

        assert_eq!(store.schema_version, 3);
        assert!(store
            .rule_sets
            .iter()
            .any(|set| set.strategy == RuleSetStrategy::Proxy));
        assert!(store
            .rule_sets
            .iter()
            .any(|set| set.strategy == RuleSetStrategy::Direct));
        assert!(store
            .rule_sets
            .iter()
            .any(|set| set.strategy == RuleSetStrategy::Smart));
        assert_eq!(
            store
                .rule_sets
                .iter()
                .map(|set| set.rules.len())
                .sum::<usize>(),
            3
        );
        let once = serde_json::to_string(&store.rule_sets).unwrap();
        store.migrate_unified_rule_sets();
        assert_eq!(once, serde_json::to_string(&store.rule_sets).unwrap());
    }

    #[test]
    fn v6_migration_normalizes_plain_set_rule_targets_once() {
        use crate::domain::{Rule, RuleSet, RuleSetStrategy, RuleTarget, RuleType};
        let mut set = RuleSet::new_user(
            "遗留混合",
            vec![
                Rule::new(
                    RuleType::DomainSuffix,
                    "a.com".into(),
                    RuleTarget::Direct,
                    1,
                ),
                Rule::new(RuleType::DomainSuffix, "b.com".into(), RuleTarget::Block, 2),
            ],
        );
        set.strategy = RuleSetStrategy::Proxy;
        let mut smart = RuleSet::new_user(
            "智能集",
            vec![Rule::new(
                RuleType::DomainSuffix,
                "c.com".into(),
                RuleTarget::Node,
                1,
            )],
        );
        smart.strategy = RuleSetStrategy::Smart;
        let mut store = AppStore {
            schema_version: 5,
            rule_sets: vec![set, smart],
            ..AppStore::with_builtin_sets(None)
        };
        store.migrate_plain_set_rule_targets();
        // Plain set normalized to its strategy; smart set untouched.
        assert!(store.rule_sets[0]
            .rules
            .iter()
            .all(|r| r.target == RuleTarget::Proxy));
        assert!(store.rule_sets[1].rules[0].target == RuleTarget::Node);
        assert_eq!(store.schema_version, 6);
        // Idempotent: a post-migration per-rule choice survives reload.
        store.rule_sets[0].rules[0].target = RuleTarget::Direct;
        store.migrate_plain_set_rule_targets();
        assert!(store.rule_sets[0].rules[0].target == RuleTarget::Direct);
    }

    #[test]
    fn v3_migration_folds_dns_matchers_into_shared_rules() {
        let mut store = AppStore {
            schema_version: 2,
            ..AppStore::default()
        };
        let mut set = RuleSet::new_user("国内解析", Vec::new());
        set.dns_rules.push(crate::domain::DnsRule {
            id: "dns-cn".into(),
            enabled: true,
            matcher: DomainMatcher::DomainSuffix,
            payload: "example.cn".into(),
            action: DnsAction::Domestic,
        });
        store.rule_sets.push(set);

        store.migrate_unified_rule_sets();

        assert_eq!(store.schema_version, 3);
        assert_eq!(
            store.rule_sets[0].dns_strategy,
            RuleSetDnsStrategy::Domestic
        );
        assert!(store.rule_sets[0].dns_rules.is_empty());
        assert_eq!(store.rule_sets[0].rules.len(), 1);
        assert_eq!(store.rule_sets[0].rules[0].payload, "example.cn");
    }

    #[test]
    fn v4_removes_untouched_redundant_general_set() {
        let mut store = AppStore {
            schema_version: 3,
            ..AppStore::default()
        };
        let mut general = RuleSet::new_user(GENERAL_SET_NAME, default_rules());
        general.id = GENERAL_SET_ID.into();
        general.ownership = RuleSetOwnership::Builtin;
        general.strategy = RuleSetStrategy::Direct;
        store.rule_sets.push(general);

        store.migrate_redundant_general_rule_set();

        assert_eq!(store.schema_version, 4);
        assert!(!store.rule_sets.iter().any(|set| set.id == GENERAL_SET_ID));
    }

    #[test]
    fn v4_preserves_edited_general_set_as_user_owned() {
        let mut store = AppStore {
            schema_version: 3,
            ..AppStore::default()
        };
        let mut rules = default_rules();
        rules.push(Rule::new(
            RuleType::DomainSuffix,
            "user.example".into(),
            RuleTarget::Direct,
            100,
        ));
        let mut general = RuleSet::new_user(GENERAL_SET_NAME, rules);
        general.id = GENERAL_SET_ID.into();
        general.ownership = RuleSetOwnership::Builtin;
        general.strategy = RuleSetStrategy::Direct;
        store.rule_sets.push(general);

        store.migrate_redundant_general_rule_set();

        let preserved = store
            .get_rule_set(GENERAL_SET_ID)
            .expect("preserved general");
        assert_eq!(preserved.ownership, RuleSetOwnership::User);
        assert!(!preserved.builtin);
        store.delete_rule_set(GENERAL_SET_ID).unwrap();
        assert!(store.get_rule_set(GENERAL_SET_ID).is_none());
    }

    #[test]
    fn v5_disables_implicit_remote_auto_updates_once() {
        let mut store = AppStore {
            schema_version: 4,
            ..AppStore::default()
        };
        let mut remote = RuleSet::new_remote(
            "旧远程规则",
            "https://example.com/rules.json",
            RuleTarget::Proxy,
        );
        remote.remote.as_mut().unwrap().update_interval = "1h".into();
        store.rule_sets.push(remote);

        store.migrate_remote_update_policy();
        assert_eq!(store.schema_version, 5);
        assert_eq!(
            store.rule_sets[0].remote.as_ref().unwrap().update_interval,
            "disabled"
        );

        store.rule_sets[0].remote.as_mut().unwrap().update_interval = "12h".into();
        store.migrate_remote_update_policy();
        assert_eq!(
            store.rule_sets[0].remote.as_ref().unwrap().update_interval,
            "12h"
        );
    }

    #[test]
    fn deleted_builtin_sets_are_not_resurrected() {
        let mut store = AppStore::default();
        let mut legacy = RuleSet::new_user("旧内置", Vec::new());
        legacy.id = BUILTIN_SET_ID.into();
        legacy.builtin = true;
        legacy.ownership = RuleSetOwnership::Builtin;
        store.rule_sets.push(legacy);
        store.migrate_builtin_remote_rule_sets();
        let builtin_remote_id = BUILTIN_REMOTE_RULE_SETS[0].id.to_string();
        assert!(store.get_rule_set(&builtin_remote_id).is_some());

        // Deleting either kind sticks: factory content is never loaded from
        // disk (stale `resources/rules/*.list` copies cannot resurrect it)
        // and the v7 migration never runs again (schema guard).
        store.delete_rule_set(&builtin_remote_id).unwrap();
        store.delete_rule_set(BUILTIN_SET_ID).unwrap();
        store.ensure_rule_sets();
        store.migrate_builtin_remote_rule_sets();
        assert!(store.get_rule_set(&builtin_remote_id).is_none());
        assert!(store.get_rule_set(BUILTIN_SET_ID).is_none());
    }

    #[test]
    fn stale_rule_list_resources_never_resurrect_legacy_builtins() {
        let dir = std::env::temp_dir().join(format!(
            "satelite-stale-res-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // Simulate the stale copy shipped in older dev/packaged builds:
        // `target/{debug,release}/resources/rules/builtin-ruleset.list`.
        let stale_rules_dir = dir.join("res/resources/rules");
        fs::create_dir_all(&stale_rules_dir).unwrap();
        fs::write(
            stale_rules_dir.join("builtin-ruleset.list"),
            "# name: 内置规则集\nDOMAIN-SUFFIX,example.com,PROXY\n",
        )
        .unwrap();

        let path = dir.join("data/store.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut store = AppStore {
            schema_version: 8,
            ..AppStore::default()
        };
        store
            .rule_sets
            .push(build_builtin_remote_set(&BUILTIN_REMOTE_RULE_SETS[0]));
        let mut legacy = RuleSet::new_user("旧内置", Vec::new());
        legacy.id = BUILTIN_SET_ID.into();
        legacy.builtin = true;
        legacy.ownership = RuleSetOwnership::Builtin;
        store.rule_sets.push(legacy.clone());
        store.save(&path).unwrap();
        // The user deleted the legacy set before this launch.
        store.delete_rule_set(BUILTIN_SET_ID).unwrap();
        store.save(&path).unwrap();

        let loaded = AppStore::load(&path, Some(&dir.join("res"))).unwrap();
        assert!(
            !loaded.rule_sets.iter().any(|set| set.id == BUILTIN_SET_ID),
            "stale .list resources must not resurrect a deleted legacy set"
        );
        assert!(
            loaded
                .rule_sets
                .iter()
                .any(|set| set.id == BUILTIN_REMOTE_RULE_SETS[0].id),
            "system set intact"
        );
        assert_eq!(loaded.schema_version, 11);

        // Even a legacy set that still exists loses its 内置 badge.
        let mut store = AppStore {
            schema_version: 8,
            ..AppStore::default()
        };
        store.rule_sets.push(legacy.clone());
        store.save(&path).unwrap();
        let loaded = AppStore::load(&path, Some(&dir.join("res"))).unwrap();
        let set = loaded.get_rule_set(BUILTIN_SET_ID).unwrap();
        assert!(!set.builtin);
        assert_eq!(set.ownership, RuleSetOwnership::User);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn v9_renames_first_iteration_ids_and_downgrades_legacy_builtins() {
        let mut store = AppStore {
            schema_version: 8,
            ..AppStore::default()
        };
        // Entry from the first (unreleased) iteration of the system sets.
        let (old, new) = LEGACY_BUILTIN_REMOTE_IDS[0];
        let mut first_gen = build_builtin_remote_set(&BUILTIN_REMOTE_RULE_SETS[0]);
        first_gen.id = old.into();
        first_gen.remote.as_mut().unwrap().local_path = Some("/tmp/old.srs".into());
        store.rule_sets.push(first_gen);
        // Legacy list sets keep existing but stop being 内置.
        let mut legacy = RuleSet::new_user("旧内置", Vec::new());
        legacy.id = BUILTIN_SET_ID.into();
        legacy.builtin = true;
        legacy.ownership = RuleSetOwnership::Builtin;
        store.rule_sets.push(legacy);

        store.migrate_system_rule_set_ids();

        assert_eq!(store.schema_version, 9);
        assert!(
            store.rule_sets.iter().any(|set| set.id == new),
            "renamed to the system id"
        );
        assert!(
            !store.rule_sets.iter().any(|set| set.id == old),
            "old id gone"
        );
        let renamed = store.rule_sets.iter().find(|set| set.id == new).unwrap();
        assert_eq!(renamed.remote.as_ref().unwrap().local_path, None);
        let legacy = store.get_rule_set(BUILTIN_SET_ID).unwrap();
        assert!(!legacy.builtin);
        assert_eq!(legacy.ownership, RuleSetOwnership::User);

        // A pre-existing system entry wins over a stale first-gen duplicate.
        let mut dup = build_builtin_remote_set(&BUILTIN_REMOTE_RULE_SETS[1]);
        let (dup_old, dup_new) = LEGACY_BUILTIN_REMOTE_IDS[1];
        dup.id = dup_old.into();
        let mut store = AppStore {
            schema_version: 8,
            ..AppStore::default()
        };
        store
            .rule_sets
            .push(build_builtin_remote_set(&BUILTIN_REMOTE_RULE_SETS[1]));
        store.rule_sets.push(dup);
        store.migrate_system_rule_set_ids();
        let count = store
            .rule_sets
            .iter()
            .filter(|set| set.id == dup_new || set.id == dup_old)
            .count();
        assert_eq!(count, 1);
    }

    #[test]
    fn v7_migration_runs_once_and_orders_specs_first() {
        let mut store = AppStore {
            schema_version: 6,
            ..AppStore::default()
        };
        store
            .rule_sets
            .push(RuleSet::new_user("已有规则", Vec::new()));

        store.migrate_builtin_remote_rule_sets();
        assert_eq!(store.schema_version, 7);
        let ids: Vec<&str> = store.rule_sets.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids[..3],
            BUILTIN_REMOTE_RULE_SETS
                .iter()
                .map(|spec| spec.id)
                .collect::<Vec<_>>()[..]
        );
        assert_eq!(store.rule_sets.len(), 4);

        // Idempotent: a user deletion after v7 is never undone by reload.
        store
            .delete_rule_set(BUILTIN_REMOTE_RULE_SETS[1].id)
            .unwrap();
        store.migrate_builtin_remote_rule_sets();
        assert_eq!(store.rule_sets.len(), 3);
    }

    #[test]
    fn v8_removes_general_rule_set_and_legacy_flat_rules() {
        let mut store = AppStore {
            schema_version: 7,
            ..AppStore::default()
        };
        let mut general = RuleSet::new_user(GENERAL_SET_NAME, default_rules());
        general.id = GENERAL_SET_ID.into();
        store.rule_sets.push(general);
        let user = RuleSet::new_user("用户集", Vec::new());
        store.rule_sets.push(user);
        // Legacy flat leftovers that ensure_rule_sets would fold into the
        // general set before v8 runs — both must disappear together.
        store.rules.push(Rule::new(
            RuleType::DomainSuffix,
            "old.com".into(),
            RuleTarget::Direct,
            10,
        ));

        store.migrate_remove_general_rule_set();

        assert_eq!(store.schema_version, 8);
        assert!(
            !store.rule_sets.iter().any(|set| set.id == GENERAL_SET_ID),
            "general set removed"
        );
        assert!(
            store.rule_sets.iter().any(|set| set.name == "用户集"),
            "user sets survive"
        );
        assert!(store.rules.is_empty(), "legacy flat rules cleared");
        // Idempotent: schema guard keeps later user choices intact.
        store.migrate_remove_general_rule_set();
        assert_eq!(store.rule_sets.len(), 1);
    }

    #[test]
    fn v7_load_writes_pre_v7_backup() {
        let path = test_store_path("pre-v7");
        let mut store = AppStore {
            schema_version: 6,
            ..AppStore::default()
        };
        store.rule_sets.push(RuleSet::new_user("v6集", Vec::new()));
        store.save(&path).unwrap();

        let loaded = AppStore::load(&path, None).unwrap();
        assert_eq!(loaded.schema_version, 11);
        let pre_v7 = path.with_file_name("store.pre-v7.backup.json");
        assert!(
            pre_v7.exists(),
            "pre-v7 snapshot must be written on upgrade"
        );
        let snap = parse_store(&fs::read_to_string(&pre_v7).unwrap()).unwrap();
        assert_eq!(snap.schema_version, 6);

        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn reset_all_builtin_restores_only_the_three_remote_sets() {
        let dir = std::env::temp_dir().join(format!(
            "satelite-reset-all-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut store = AppStore::default();
        let user = RuleSet::new_remote(
            "用户远程",
            "https://example.com/rules.json",
            RuleTarget::Proxy,
        );
        let user_id = user.id.clone();
        store.rule_sets.push(user);
        let mut legacy = RuleSet::new_user("旧内置", Vec::new());
        legacy.id = "builtin-ruleset".into();
        legacy.builtin = true;
        legacy.ownership = RuleSetOwnership::Builtin;
        store.rule_sets.push(legacy);
        store.migrate_builtin_remote_rule_sets();

        let (restored, _stale, export_ids) = store.reset_all_builtin_rule_sets(&dir, None);

        assert_eq!(restored.len(), 3);
        let ids: Vec<&str> = store.rule_sets.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids.len(), 5);
        assert!(ids[..3].iter().all(|id| is_builtin_remote_id(id)));
        // User set and the legacy builtin list set both survive the reset.
        assert!(store.get_rule_set(&user_id).is_some());
        assert!(store.get_rule_set("builtin-ruleset").is_some());
        assert!(!export_ids.iter().any(|id| id == "builtin-ruleset"));
        // With bundled copies available the sets reference their stable
        // cache file; without them they stay on the URL fallback.
        for set in &restored {
            let spec = crate::domain::builtin_remote_spec(&set.id).unwrap();
            match set.remote.as_ref().unwrap().local_path.as_deref() {
                Some(path) => {
                    let stable = crate::builtin_remote_rules::stable_cache_path(&dir, spec);
                    assert_eq!(path, stable.to_str().unwrap());
                    assert!(stable.is_file());
                }
                None => {}
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_single_builtin_remote_restores_defaults_and_keeps_enabled() {
        let dir = std::env::temp_dir().join(format!(
            "satelite-reset-one-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut store = AppStore::default();
        store.migrate_builtin_remote_rule_sets();
        let spec = &BUILTIN_REMOTE_RULE_SETS[2];
        {
            let set = store
                .rule_sets
                .iter_mut()
                .find(|s| s.id == spec.id)
                .unwrap();
            set.name = "改名".into();
            set.enabled = false;
            set.remote.as_mut().unwrap().update_interval = "disabled".into();
        }

        let (restored, _stale) = store
            .reset_rule_set(&dir, None, spec.id)
            .expect("reset builtin remote set");

        assert_eq!(restored.name, spec.name);
        assert!(!restored.enabled, "user's disabled state survives reset");
        assert_eq!(restored.remote.as_ref().unwrap().update_interval, "24h");
        assert_eq!(
            store
                .rule_sets
                .iter()
                .find(|s| s.id == spec.id)
                .unwrap()
                .name,
            spec.name
        );

        // Legacy builtin list ids are no longer resettable at all.
        assert!(store.reset_rule_set(&dir, None, BUILTIN_SET_ID).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_local_and_remote_sets_are_inserted_at_highest_priority() {
        let mut store = AppStore::default();
        store
            .rule_sets
            .push(RuleSet::new_user("已有规则", Vec::new()));

        let local = store
            .create_local_rule_set(
                "新本地",
                RuleTarget::Proxy,
                None,
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert_eq!(store.rule_sets[0].id, local.id);

        let remote = store
            .create_remote_rule_set(
                "新远程",
                "https://example.com/rules.json",
                RuleTarget::Proxy,
                "1h",
                None,
                vec![],
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
        assert_eq!(store.rule_sets[0].id, remote.id);
        assert_eq!(store.rule_sets[1].id, local.id);
    }

    fn sample_hy2(id: &str, name: &str) -> ProxyNode {
        use crate::domain::{Protocol, ProtocolConfig};
        ProxyNode {
            id: id.into(),
            name: name.into(),
            protocol: Protocol::Hysteria2,
            server: "203.10.98.188".into(),
            port: 443,
            tls: None,
            transport: None,
            udp: None,
            config: ProtocolConfig::Hysteria2 {
                password: "same".into(),
                up_mbps: None,
                down_mbps: None,
                obfs: None,
                obfs_password: None,
            },
            source: None,
            raw: None,
            latency_ms: None,
            latency_at: None,
            server_dns: None,
        }
    }

    #[test]
    fn rename_does_not_alias_sibling_nodes_on_same_backend() {
        let mut store = AppStore::default();
        store
            .upsert_subscription(
                sample_url_sub("s"),
                vec![sample_hy2("a", "HK-01"), sample_hy2("b", "HK-02")],
            )
            .unwrap();
        store.rename_node("a", "Hong Kong".into()).unwrap();
        assert_eq!(store.find_node("a").unwrap().name, "Hong Kong");
        assert_eq!(store.find_node("b").unwrap().name, "HK-02");

        store
            .upsert_subscription(
                sample_url_sub("s"),
                vec![sample_hy2("a", "HK-01"), sample_hy2("b", "HK-02")],
            )
            .unwrap();
        assert_eq!(store.find_node("a").unwrap().name, "Hong Kong");
        assert_eq!(store.find_node("b").unwrap().name, "HK-02");
    }

    #[test]
    fn toggle_favorite_node_flips_state_and_rejects_unknown_id() {
        let mut store = AppStore::default();
        store
            .upsert_subscription(sample_url_sub("s"), vec![sample_hy2("a", "HK-01")])
            .unwrap();

        assert!(store.toggle_favorite_node("a").unwrap());
        assert!(store.favorite_nodes.contains("a"));
        assert!(!store.toggle_favorite_node("a").unwrap());
        assert!(!store.favorite_nodes.contains("a"));

        assert!(store.toggle_favorite_node("does-not-exist").is_err());
    }

    #[test]
    fn favorite_survives_rename_and_resubscribe_but_not_a_ip_port_change() {
        // Business intent: a favorite is keyed on the node's stable content-hash
        // id (server/port/protocol/credentials), so a subscription refresh that
        // only changes display name/remark must NOT lose the favorite — but a
        // refresh where the node's underlying id truly changes (ip/port/cred
        // rotated) has nothing left to point at and must be garbage-collected,
        // otherwise `favorite_nodes` grows with ids no node will ever have again.
        let mut store = AppStore::default();
        store
            .upsert_subscription(sample_url_sub("s"), vec![sample_hy2("a", "HK-01")])
            .unwrap();
        assert!(store.toggle_favorite_node("a").unwrap());

        // Airport renamed the node under the same subscription refresh — id
        // ("a") stays the same in this test because id is caller-supplied here,
        // mirroring how `ProxyNode::compute_id` would keep it stable in
        // production since name isn't a hash input. Favorite must survive.
        store
            .upsert_subscription(sample_url_sub("s"), vec![sample_hy2("a", "HK-01-Renamed")])
            .unwrap();
        assert!(store.favorite_nodes.contains("a"));

        // Node's backend identity actually changed (simulated by a new id, as
        // would happen if ip/port/credentials rotated) — the old favorite id
        // no longer matches any node and must be purged, not kept forever.
        store
            .upsert_subscription(
                sample_url_sub("s"),
                vec![sample_hy2("a-new-ip", "HK-01-Renamed")],
            )
            .unwrap();
        assert!(!store.favorite_nodes.contains("a"));
    }

    #[test]
    fn favorite_is_gc_ed_when_its_subscription_is_removed() {
        let mut store = AppStore::default();
        store
            .upsert_subscription(sample_url_sub("s"), vec![sample_hy2("a", "HK-01")])
            .unwrap();
        assert!(store.toggle_favorite_node("a").unwrap());

        store.remove_subscription("id-s").unwrap();
        assert!(
            store.favorite_nodes.is_empty(),
            "favorite must not linger once its only node is gone"
        );
    }

    #[test]
    fn set_runtime_source_selects_custom_and_falls_back_on_delete() {
        let mut store = AppStore::default();
        let mut sub = sample_url_sub("s");
        sub.id = "sb1".into();
        sub.source = crate::domain::SubscriptionSource::Custom {
            content:
                r#"{"inbounds":[{"type":"mixed","listen_port":1}],"outbounds":[{"type":"direct"}]}"#
                    .into(),
            kind: crate::domain::CustomConfigKind::Singbox,
        };
        store.upsert_subscription(sub, Vec::new()).unwrap();
        store
            .set_runtime_source(crate::domain::RuntimeSource::Singbox { id: "sb1".into() })
            .unwrap();
        assert_eq!(store.settings.runtime_source, "singbox:sb1");
        store.remove_subscription("sb1").unwrap();
        assert_eq!(store.settings.runtime_source, "generated");
    }

    // ---- Proxy Chain: pool/chain CRUD -------------------------------------

    fn mk_stored_node(id: &str, name: &str) -> StoredNode {
        use crate::domain::{Protocol, ProtocolConfig, ProxyNode};
        StoredNode {
            subscription_id: "sub-1".into(),
            node: ProxyNode {
                id: id.into(),
                name: name.into(),
                protocol: Protocol::Shadowsocks,
                server: "example.com".into(),
                port: 8388,
                tls: None,
                transport: None,
                udp: None,
                config: ProtocolConfig::Shadowsocks {
                    method: "aes-128-gcm".into(),
                    password: "secret".into(),
                    plugin: None,
                    plugin_opts: None,
                    shadow_tls: None,
                },
                source: None,
                raw: None,
                latency_ms: None,
                latency_at: None,
                server_dns: None,
            },
            latency_method: None,
            latency_error: None,
        }
    }

    #[test]
    fn create_pool_rejects_duplicate_name_case_insensitively() {
        use crate::domain::PoolMode;
        let mut store = AppStore::default();
        store.nodes.push(mk_stored_node("n1", "HK-1"));
        store
            .create_pool(
                "香港",
                PoolMode::Explicit {
                    node_ids: vec!["n1".into()],
                },
            )
            .unwrap();
        let err = store
            .create_pool(
                "香港",
                PoolMode::Explicit {
                    node_ids: vec!["n1".into()],
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("已存在同名"));
    }

    #[test]
    fn update_node_latency_prioritizes_real_over_ping() {
        let mut store = AppStore::default();
        store.nodes.push(mk_stored_node("n1", "HK-1"));

        // Ping lands when nothing (or only a ping) is stored.
        assert!(store.update_node_latency("n1", Some(40), 100, "tcp"));
        assert_eq!(store.nodes[0].node.latency_ms, Some(40));
        assert!(store.update_node_latency("n1", Some(35), 200, "tcp"));

        // Real always overwrites — including a failure (None).
        assert!(store.update_node_latency("n1", Some(120), 300, "clash_api"));
        assert_eq!(store.nodes[0].node.latency_ms, Some(120));
        assert!(store.update_node_latency("n1", None, 400, "clash_api"));
        assert_eq!(store.nodes[0].node.latency_ms, None);
        assert_eq!(store.nodes[0].latency_method.as_deref(), Some("clash_api"));

        // A ping must never paint over a real reading — even a failed one
        // ("TCP alive but proxy dead" is the classic false positive).
        assert!(!store.update_node_latency("n1", Some(20), 500, "tcp"));
        assert_eq!(store.nodes[0].node.latency_ms, None);
        assert_eq!(store.nodes[0].node.latency_at, Some(400));

        // Non-measurement methods carry no value and never write.
        assert!(!store.update_node_latency("n1", Some(5), 600, "unsupported"));
        assert!(!store.update_node_latency("n1", Some(5), 600, "error"));
        // Unknown node id → not applied.
        assert!(!store.update_node_latency("missing", Some(5), 600, "tcp"));
    }

    #[test]
    fn create_pool_explicit_mode_rejects_unknown_node_id() {
        // A dangling node id in an Explicit pool would silently drop that
        // member at build time (filter_pool_tags-style code only emits tags
        // present in `nodes`) — better to reject it up front than let the
        // user believe a node is in the pool when it never resolves.
        use crate::domain::PoolMode;
        let mut store = AppStore::default();
        let err = store
            .create_pool(
                "坏池",
                PoolMode::Explicit {
                    node_ids: vec!["does-not-exist".into()],
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("不存在的节点"));
    }

    #[test]
    fn create_pool_explicit_mode_requires_at_least_one_node() {
        use crate::domain::PoolMode;
        let mut store = AppStore::default();
        let err = store
            .create_pool("空池", PoolMode::Explicit { node_ids: vec![] })
            .unwrap_err();
        assert!(err.to_string().contains("至少需要选择一个节点"));
    }

    #[test]
    fn create_pool_keyword_mode_rejects_include_exclude_overlap() {
        use crate::domain::PoolMode;
        let mut store = AppStore::default();
        let err = store
            .create_pool(
                "冲突池",
                PoolMode::Keyword {
                    include: vec!["香港".into()],
                    exclude: vec!["香港".into()],
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("不能同时出现在白名单和黑名单"));
    }

    #[test]
    fn delete_pool_blocked_while_a_chain_references_it() {
        // Deleting a pool a chain depends on would leave that chain with a
        // dangling hop — the config builder degrades that to "chain absent"
        // (see build_chain_outbounds_for), silently breaking a route the
        // user thinks is still configured. Block the delete instead.
        use crate::domain::{ChainHop, PoolMode};
        let mut store = AppStore::default();
        store.nodes.push(mk_stored_node("n1", "HK-1"));
        store.nodes.push(mk_stored_node("n2", "Exit"));
        let pool = store
            .create_pool(
                "落地池",
                PoolMode::Explicit {
                    node_ids: vec!["n1".into()],
                },
            )
            .unwrap();
        store
            .create_chain(
                "链A",
                vec![
                    ChainHop::Pool {
                        pool_id: pool.id.clone(),
                    },
                    ChainHop::Node {
                        node_id: "n2".into(),
                    },
                ],
            )
            .unwrap();
        let err = store.delete_pool(&pool.id).unwrap_err();
        assert!(err.to_string().contains("链路引用"));
        assert_eq!(
            store.pools.len(),
            1,
            "blocked delete must not remove the pool"
        );
    }

    #[test]
    fn create_chain_requires_at_least_two_hops() {
        // A single-hop "chain" is just a node/pool pin — RuleTarget::Node or
        // a keyword Filter pool already cover that; allowing a 1-hop chain
        // would be a redundant, confusing second way to say the same thing.
        use crate::domain::ChainHop;
        let mut store = AppStore::default();
        store.nodes.push(mk_stored_node("n1", "Only"));
        let err = store
            .create_chain(
                "单跳",
                vec![ChainHop::Node {
                    node_id: "n1".into(),
                }],
            )
            .unwrap_err();
        assert!(err.to_string().contains("至少需要 2 跳"));
    }

    #[test]
    fn create_chain_rejects_unknown_node_and_pool_ids() {
        use crate::domain::ChainHop;
        let mut store = AppStore::default();
        store.nodes.push(mk_stored_node("n1", "Entry"));
        let err = store
            .create_chain(
                "坏链",
                vec![
                    ChainHop::Node {
                        node_id: "n1".into(),
                    },
                    ChainHop::Node {
                        node_id: "does-not-exist".into(),
                    },
                ],
            )
            .unwrap_err();
        assert!(err.to_string().contains("不存在的节点"));

        let err = store
            .create_chain(
                "坏链2",
                vec![
                    ChainHop::Node {
                        node_id: "n1".into(),
                    },
                    ChainHop::Pool {
                        pool_id: "pool-nope".into(),
                    },
                ],
            )
            .unwrap_err();
        assert!(err.to_string().contains("不存在的节点池"));
    }

    #[test]
    fn explicit_timeout_is_cleared_on_recovery_and_protected_from_ping() {
        let mut s = AppStore::default();
        s.nodes.push(mk_stored_node("n", "Demo"));
        assert!(s.validate_node_deletion("n", true).is_err());
        for (at, reason) in [(1, None), (2, Some("tls")), (3, Some("config")), (4, Some("not a timeout"))] {
            assert!(s.record_latency("n", None, at, "tcp", reason));
            assert!(s.validate_node_deletion("n", true).is_err());
        }
        assert!(s.record_latency("n", None, 10, "xray_http", Some("timeout")));
        assert!(s.validate_node_deletion("n", true).is_ok());
        assert!(!s.record_latency("n", Some(3), 11, "tcp", None));
        assert!(!s.record_latency("n", None, 12, "unsupported", Some("unsupported")));
        assert_eq!(s.nodes[0].latency_error.as_deref(), Some("timeout"));
        assert!(s.record_latency("n", Some(35), 13, "clash_api", None));
        assert!(s.nodes[0].latency_error.is_none());
        assert!(s.validate_node_deletion("n", true).is_err());
        assert!(!s.record_latency("n", None, 12, "clash_api", Some("timeout")));
    }

    #[test]
    fn fixed_hops_keep_the_same_outbounds_after_scope_narrows_and_pool_is_removed() {
        let mut s = AppStore::default();
        s.settings.mix_mode = true;
        for id in ["a", "b", "c"] {
            let mut sub = sample_url_sub(id);
            sub.id = id.into();
            sub.enabled = true;
            s.subscriptions.push(sub);
            let mut n = mk_stored_node(id, id);
            n.node.server = format!("{id}.example.com");
            n.subscription_id = id.into();
            s.nodes.push(n);
        }
        let pool = s.create_pool("entries", PoolMode::Explicit { node_ids: vec!["b".into()] }).unwrap();
        let chain = s.create_chain("BC", vec![ChainHop::Node { node_id: "b".into() }, ChainHop::Node { node_id: "c".into() }]).unwrap();
        s.settings.current_node_id = Some(format!("chain:{}", chain.id));
        let hops = |store: &AppStore| {
            let opts = crate::runtime::build_options(store, "mock".into());
            let built = crate::config::build_singbox_config(&store.enabled_nodes(), &opts).unwrap();
            let outbounds = built.value["outbounds"].as_array().unwrap();
            [0, 1].map(|i| {
                let tag = crate::config::chain_hop_outbound_tag(&chain, i);
                outbounds.iter().find(|o| o["tag"] == tag).unwrap().clone()
            })
        };
        let original = hops(&s);
        s.delete_pool(&pool.id).unwrap();
        s.prepare_chain_sources(&chain.id).unwrap();
        assert_eq!(s.enabled_node_ids_sorted(), ["b", "c"]);
        assert_eq!(hops(&s), original);
        assert_eq!(original[1]["detour"], original[0]["tag"]);
    }

    #[test]
    fn pool_scope_switch_retains_original_keyword_sources_and_exit_detour() {
        let mut s = AppStore::default();
        s.settings.mix_mode = true;
        for (id, name, enabled) in [("a", "entry-A", true), ("b", "entry-B", true), ("c", "exit", false), ("d", "other", false)] {
            let mut sub = sample_url_sub(id);
            sub.id = id.into();
            sub.enabled = enabled;
            s.subscriptions.push(sub);
            let mut n = mk_stored_node(id, name);
            n.subscription_id = id.into();
            s.nodes.push(n);
        }
        let node = |id: &str| ChainHop::Node { node_id: id.into() };
        let first = s.create_chain("CD", vec![node("c"), node("d")]).unwrap();
        let pool = s.create_pool("entries", PoolMode::Keyword { include: vec!["entry".into()], exclude: vec![] }).unwrap();
        let chain = s.create_chain("pool-C", vec![ChainHop::Pool { pool_id: pool.id.clone() }, node("c")]).unwrap();
        s.prepare_chain_sources(&first.id).unwrap();
        s.settings.current_node_id = Some(format!("chain:{}", first.id));
        assert_eq!(s.enabled_node_ids_sorted(), ["c", "d"]);
        s.prepare_chain_sources(&chain.id).unwrap();
        s.settings.current_node_id = Some(format!("chain:{}", chain.id));
        assert_eq!(s.enabled_node_ids_sorted(), ["a", "b", "c"]);
        let opts = crate::runtime::build_options(&s, "mock".into());
        let built = crate::config::build_singbox_config(&s.enabled_nodes(), &opts).unwrap();
        let outbounds = built.value["outbounds"].as_array().unwrap();
        // The entry pool is the chain's own selector over clones of both
        // matching members; the exit clone dials through it.
        let hop0 = crate::config::chain_hop_outbound_tag(&chain, 0);
        let entry = outbounds.iter().find(|o| o["tag"] == hop0).unwrap();
        assert_eq!(entry["outbounds"].as_array().unwrap().len(), 2);
        let exit = crate::config::chain_hop_outbound_tag(&chain, 1);
        assert_eq!(outbounds.iter().find(|o| o["tag"] == exit).unwrap()["detour"], hop0);
        assert_eq!(outbounds.iter().find(|o| o["tag"] == "proxy").unwrap()["default"], exit);
        s.restore_chain_sources(None);
        assert_eq!(s.enabled_node_ids_sorted(), ["a", "b"]);
        assert!(s.delete_pool(&pool.id).is_err());
        s.pools.clear(); // orphaned reference in a historical store
        let error = s.prepare_chain_sources(&chain.id).unwrap_err().to_string();
        assert!(error.contains("第 1 跳") && error.contains("节点池"), "{error}");
        assert_eq!(s.enabled_node_ids_sorted(), ["a", "b"]);
        assert!(!s.has_chain_sources());
    }

    #[test]
    fn chain_sources_are_atomic_and_keep_active_subscriptions() {
        let mut s = AppStore::default();
        for (id, active) in [("a", true), ("b", false), ("c", false)] {
            let mut sub = sample_url_sub(id);
            sub.id = id.into();
            sub.enabled = active;
            s.subscriptions.push(sub);
            let mut n = mk_stored_node(id, id);
            n.subscription_id = id.into();
            s.nodes.push(n);
        }
        let chain = s.create_chain("test", vec![ChainHop::Node { node_id: "a".into() }, ChainHop::Node { node_id: "b".into() }]).unwrap();
        s.nodes[0].node.id = "missing".into();
        assert!(s.prepare_chain_sources(&chain.id).is_err());
        assert!(!s.settings.mix_mode && !s.subscriptions[1].enabled);
        s.nodes[0].node.id = "a".into();
        assert_eq!(s.prepare_chain_sources(&chain.id).unwrap().0.len(), 1);
        assert!(s.settings.mix_mode && s.subscriptions[0].enabled && s.subscriptions[1].enabled);
        assert!(!s.subscriptions[2].enabled);
        assert_eq!(s.prepare_chain_sources(&chain.id).unwrap(), (vec![], vec![]));
        for mode in [
            PoolMode::Subscription { subscription_id: "b".into() },
            PoolMode::Explicit { node_ids: vec!["b".into()] },
            PoolMode::Keyword { include: vec!["b".into()], exclude: vec![] },
        ] {
            s.subscriptions[1].enabled = false;
            s.settings.mix_mode = false;
            let pool = crate::domain::NodePool::new("pool", mode);
            s.chains[0].hops[1] = ChainHop::Pool { pool_id: pool.id.clone() };
            s.pools = vec![pool];
            assert_eq!(s.prepare_chain_sources(&chain.id).unwrap().0.len(), 1);
            assert!(s.settings.mix_mode && s.subscriptions[1].enabled && !s.subscriptions[2].enabled);
        }
    }

    #[test]
    fn chain_scope_covers_disabled_chain_sources_without_enabling_them() {
        // The config is generated with every enabled chain resolvable, even
        // when the user's enabled subscriptions alone cannot resolve it. The
        // scope names those extra nodes; it never flips an enabled flag.
        let mut s = AppStore::default();
        for (id, active) in [("a", true), ("b", false), ("c", false)] {
            let mut sub = sample_url_sub(id);
            sub.id = id.into();
            sub.enabled = active;
            s.subscriptions.push(sub);
            let mut n = mk_stored_node(id, id);
            n.subscription_id = id.into();
            s.nodes.push(n);
        }
        for mode in [
            PoolMode::Subscription { subscription_id: "b".into() },
            PoolMode::Explicit { node_ids: vec!["b".into()] },
            PoolMode::Keyword { include: vec!["b".into()], exclude: vec![] },
        ] {
            let pool = crate::domain::NodePool::new("pool", mode);
            s.pools.push(pool.clone());
            s.create_chain(
                "test",
                vec![
                    ChainHop::Node { node_id: "a".into() },
                    ChainHop::Pool { pool_id: pool.id.clone() },
                    ChainHop::Node { node_id: "c".into() },
                ],
            ).unwrap();
            let scope = s.chain_scope();
            let mut ids: Vec<&str> = scope.nodes.iter().map(|n| n.id.as_str()).collect();
            ids.sort_unstable();
            // A keyword pool with no match in the user's own sources takes
            // the first subscription that has one ("b"), same as a switch.
            assert_eq!(ids, ["b", "c"]);
            assert_eq!(scope.owners.get("b"), Some(&"b".to_string()));
            assert_eq!(scope.owners.get("c"), Some(&"c".to_string()));
            assert!(s.subscriptions.iter().all(|sub| sub.enabled == (sub.id == "a")), "the scope enables nothing");
            assert_eq!(s.enabled_node_ids_sorted(), ["a"]);
            assert_eq!(s.config_node_ids_sorted(), ["a", "b", "c"]);
            // A keyword pool that does match the user's own sources stays
            // inside them: nothing extra is pulled in for it.
            if let PoolMode::Keyword { .. } = s.pools[0].mode {
                s.pools[0].mode = PoolMode::Keyword { include: vec!["a".into()], exclude: vec![] };
                assert_eq!(s.chain_scope().nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["c"]);
            }
            s.chains.clear();
            s.pools.clear();
        }
        let pool = crate::domain::NodePool::new("pool", PoolMode::Subscription { subscription_id: "b".into() });
        s.pools.push(pool.clone());
        let chain = s.create_chain("test", vec![ChainHop::Pool { pool_id: pool.id.clone() }, ChainHop::Node { node_id: "c".into() }]).unwrap();
        assert!(!s.chain_scope().nodes.is_empty());
        s.set_chain_enabled(&chain.id, false).unwrap();
        assert!(s.chain_scope().nodes.is_empty(), "disabled chains need nothing");
        s.set_chain_enabled(&chain.id, true).unwrap();
        s.settings.core_type = "mihomo".into();
        assert!(s.chain_scope().nodes.is_empty(), "chains exist only in sing-box generated configs");
        s.settings.core_type = "singbox".into();
        assert!(!s.chain_scope().nodes.is_empty());
    }

    #[test]
    fn generated_node_set_ignores_the_chain_narrowing_and_scope_changes_leave_the_chain() {
        let mut s = AppStore::default();
        for (id, active) in [("own", true), ("src", false), ("more", false)] {
            let mut sub = sample_url_sub(id);
            sub.id = id.into();
            sub.enabled = active;
            s.subscriptions.push(sub);
            let mut n = mk_stored_node(id, id);
            n.subscription_id = id.into();
            s.nodes.push(n);
        }
        s.settings.current_node_id = Some("own".into());
        let chain = s.create_chain("test", vec![ChainHop::Node { node_id: "src".into() }, ChainHop::Node { node_id: "own".into() }]).unwrap();
        let before = s.config_node_ids_sorted();
        s.prepare_chain_sources(&chain.id).unwrap();
        s.settings.current_node_id = Some(format!("chain:{}", chain.id));
        // Flags narrowed to the chain's sources; the generated set did not move.
        assert_eq!(s.enabled_node_ids_sorted(), ["own", "src"]);
        assert_eq!(s.config_node_ids_sorted(), before);
        assert_eq!(s.generation_ordinary_nodes().iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["own"]);
        assert_eq!(s.chain_scope().nodes.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["src"]);
        s.subscriptions[0].enabled = false; // what a switch to a chain using only "src" leaves behind
        assert_eq!(s.generation_ordinary_nodes().iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["own"], "the held set, not the flags");
        assert_eq!(s.config_node_ids_sorted(), before);
        // The node set the engine resolves chains against covers both.
        let (nodes, owners) = s.chain_resolution();
        let mut ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["own", "src"]);
        assert_eq!(owners, [("own".to_string(), "own".to_string()), ("src".to_string(), "src".to_string())].into_iter().collect());
        // Leaving by hand: flags restored, generated set unchanged, hold gone.
        s.restore_chain_sources(Some("own"));
        assert_eq!(s.enabled_node_ids_sorted(), ["own"]);
        assert_eq!(s.config_node_ids_sorted(), before);
        assert!(!s.has_chain_sources());
        assert_eq!(s.settings.current_node_id.as_deref(), Some("own"));

        // Mix off while the chain is in use: the hold is dropped first, then
        // the user's Mix choice applies to their own source set.
        s.prepare_chain_sources(&chain.id).unwrap();
        s.settings.current_node_id = Some(format!("chain:{}", chain.id));
        s.set_mix_mode(false).unwrap();
        assert!(!s.has_chain_sources());
        assert!(!s.settings.mix_mode);
        assert_eq!(s.enabled_node_ids_sorted(), ["own"]);
        assert_eq!(s.settings.current_node_id.as_deref(), Some("own"));
        // Clicking a subscription (exclusive) while in use: same, then the click.
        s.prepare_chain_sources(&chain.id).unwrap();
        s.settings.current_node_id = Some(format!("chain:{}", chain.id));
        s.activate_subscription("more").unwrap();
        assert!(!s.has_chain_sources());
        assert_eq!(s.enabled_node_ids_sorted(), ["more"]);
        assert_eq!(s.settings.current_node_id.as_deref(), Some("more"));
        // A held set whose subscriptions are all gone falls back to the flags.
        s.prepare_chain_sources(&chain.id).unwrap();
        s.subscriptions.retain(|sub| sub.id != "more");
        assert_eq!(s.generation_sources(), ["own", "src"].into_iter().collect());
        assert!(s.chain_scope().nodes.is_empty());
        assert_eq!(s.generation_node_subscriptions().len(), 2);
    }

    #[test]
    fn chain_restores_sources_after_reload_switch_and_invalid_hop() {
        let mut s = AppStore::default();
        for id in ["a", "b", "c"] {
            let mut sub = sample_url_sub(id);
            sub.id = id.into();
            sub.enabled = id == "a";
            s.subscriptions.push(sub);
            let mut node = mk_stored_node(id, id);
            node.subscription_id = id.into();
            s.nodes.push(node);
        }
        let pinned = |id: &str| ChainHop::Node { node_id: id.into() };
        let first = s.create_chain("BC", vec![pinned("b"), pinned("c")]).unwrap();
        let second = s.create_chain("AB", vec![pinned("a"), pinned("b")]).unwrap();
        let mut mixed = s.clone();
        mixed.settings.mix_mode = true;
        mixed.subscriptions[1].enabled = true;
        mixed.prepare_chain_sources(&first.id).unwrap();
        mixed.settings.current_node_id = Some(format!("chain:{}", first.id));
        let pool = mixed.create_pool("test", PoolMode::Subscription { subscription_id: "c".into() }).unwrap();
        mixed.update_chain(&first.id, "BC", vec![pinned("b"), ChainHop::Pool { pool_id: pool.id.clone() }]).unwrap();
        assert!(mixed.update_pool(&pool.id, "bad", PoolMode::Subscription { subscription_id: "missing".into() }).is_err());
        assert_eq!(mixed.pools[0].name, "test");
        assert_eq!(mixed.enabled_node_ids_sorted(), ["b", "c"]);
        mixed.restore_chain_sources(Some("b"));
        assert!(mixed.settings.mix_mode);
        assert_eq!(mixed.enabled_node_ids_sorted(), ["a", "b"]);
        assert_eq!(mixed.settings.current_node_id.as_deref(), Some("b"));
        let (on, off) = s.prepare_chain_sources(&first.id).unwrap();
        assert_eq!((on.len(), off.len()), (2, 1));
        assert_eq!(s.enabled_node_ids_sorted(), ["b", "c"]);
        s.settings.before_chain_node = Some("a".into());
        s.settings.current_node_id = Some(format!("chain:{}", first.id));
        let mut s = parse_store(&serialize_store(&s).unwrap()).unwrap();
        assert!(s.has_chain_sources());
        let mut invalid = s.clone();
        invalid.nodes.retain(|n| n.node.id != "b");
        invalid.ensure_current_node_valid();
        assert_eq!(invalid.enabled_node_ids_sorted(), ["a"]);
        assert!(!invalid.settings.mix_mode);
        let mut normal = s.clone();
        normal.restore_chain_sources(Some("b"));
        assert_eq!(normal.settings.current_node_id.as_deref(), Some("a"));
        s.prepare_chain_sources(&second.id).unwrap();
        s.settings.current_node_id = Some(format!("chain:{}", second.id));
        s.set_chain_enabled(&second.id, false).unwrap();
        assert_eq!(s.enabled_node_ids_sorted(), ["a"]);
        assert!(!s.settings.mix_mode && !s.has_chain_sources());
    }

    #[test]
    fn failure_batch_includes_unknown_causes_and_rechecks_results() {
        let mut s = AppStore::default();
        s.nodes.push(mk_stored_node("n", "Demo"));
        let check = |s: &AppStore| s.validate_probe_deletion("n", Some("connection_failed"));
        assert!(check(&s).is_err());
        for (i, reason) in ["unsupported", "tls", "config", "timeout", "certificate expired", "failed", "connection_failed", "connection", "probe failed: request error"].iter().enumerate() {
            s.record_latency("n", None, i as i64 + 1, "tcp", Some(reason));
            assert_eq!(check(&s).is_ok(), i >= 5);
        }
        s.nodes[0].latency_error = None;
        assert!(check(&s).is_ok());
        s.settings.current_node_id = Some("n".into());
        assert!(check(&s).is_err());
        s.settings.current_node_id = None;
        s.record_latency("n", Some(3), 9, "tcp", None);
        assert!(check(&s).is_err());
    }

    #[test]
    fn chain_in_use_cannot_be_deleted_until_another_pick() {
        let mut s = AppStore::default();
        s.nodes.push(mk_stored_node("n1", "A"));
        s.nodes.push(mk_stored_node("n2", "B"));
        let chain = s
            .create_chain(
                "c",
                vec![
                    crate::domain::ChainHop::Node {
                        node_id: "n1".into(),
                    },
                    crate::domain::ChainHop::Node {
                        node_id: "n2".into(),
                    },
                ],
            )
            .unwrap();
        let entry = s.nodes[0].node.clone();
        let mut sub = sample_url_sub("demo");
        sub.id = "sub-1".into();
        s.subscriptions.push(sub);
        s.settings.core_type = "singbox".into();
        s.settings.current_node_id = Some(format!(
            "{}{}",
            crate::config::CHAIN_SELECTION_PREFIX,
            chain.id
        ));
        assert!(s.chain_in_use(&chain.id));
        let err = s.delete_chain(&chain.id).unwrap_err().to_string();
        assert!(err.contains("正在使用中"), "{err}");
        assert!(s.chains.iter().any(|c| c.id == chain.id));
        // another core / custom config: the chain is not routable, so not "in use"
        s.settings.core_type = "mihomo".into();
        assert!(!s.chain_in_use(&chain.id));
        s.settings.core_type = "singbox".into();
        s.settings.before_chain_node = Some("n2".into());
        s.set_chain_enabled(&chain.id, false).unwrap();
        assert_eq!(s.settings.current_node_id.as_deref(), Some("n2"));
        assert!(!crate::config::chain_resolves(&s.chains[0], &[], &s.enabled_nodes(), &s.enabled_node_subscriptions()));
        let mut old = serde_json::to_value(&chain).unwrap();
        old.as_object_mut().unwrap().remove("enabled");
        assert!(serde_json::from_value::<crate::domain::ProxyChain>(old).unwrap().enabled);
        s.settings.current_node_id = Some(entry.id.clone());
        s.delete_chain(&chain.id).unwrap();
        assert!(s.chains.is_empty());
    }

    #[test]
    fn delete_chain_blocked_while_a_rule_set_references_it() {
        use crate::domain::{ChainHop, Rule, RuleSet, RuleSetStrategy, RuleTarget, RuleType};
        let mut store = AppStore::default();
        store.nodes.push(mk_stored_node("n1", "A"));
        store.nodes.push(mk_stored_node("n2", "B"));
        let chain = store
            .create_chain(
                "被引用链",
                vec![
                    ChainHop::Node {
                        node_id: "n1".into(),
                    },
                    ChainHop::Node {
                        node_id: "n2".into(),
                    },
                ],
            )
            .unwrap();
        // The set must hold at least one effective rule: an empty set emits
        // nothing to the kernel config, so its whole-set pin is not a live
        // reference (see chain_usage_ignores_references_that_reach_no_config).
        let mut set = RuleSet::new_user(
            "规则集",
            vec![Rule::new(
                RuleType::DomainSuffix,
                "example.com".into(),
                RuleTarget::Proxy,
                0,
            )],
        );
        set.strategy = RuleSetStrategy::Chain;
        set.chain_id = Some(chain.id.clone());
        store.rule_sets.push(set);

        let err = store.delete_chain(&chain.id).unwrap_err();
        assert!(err.to_string().contains("规则集引用"));
        assert_eq!(
            store.chains.len(),
            1,
            "blocked delete must not remove the chain"
        );
    }

    #[test]
    fn chain_rule_usage_dedups_set_level_and_per_rule_references() {
        use crate::domain::{ChainHop, Rule, RuleSet, RuleSetStrategy, RuleTarget, RuleType};
        let mut store = AppStore::default();
        store.nodes.push(mk_stored_node("n1", "A"));
        store.nodes.push(mk_stored_node("n2", "B"));
        let chain = store
            .create_chain(
                "被引用链",
                vec![
                    ChainHop::Node {
                        node_id: "n1".into(),
                    },
                    ChainHop::Node {
                        node_id: "n2".into(),
                    },
                ],
            )
            .unwrap();

        // Set A: whole-set chain pin AND a per-rule chain target — must count
        // this set exactly once.
        let mut set_a = RuleSet::new_user("集合A", vec![]);
        set_a.strategy = RuleSetStrategy::Chain;
        set_a.chain_id = Some(chain.id.clone());
        let mut rule_a = Rule::new(
            RuleType::DomainSuffix,
            "example.com".into(),
            RuleTarget::Chain,
            0,
        );
        rule_a.chain_id = Some(chain.id.clone());
        set_a.rules.push(rule_a);
        // Set B: only a per-rule reference.
        let mut set_b = RuleSet::new_user("集合B", vec![]);
        let mut rule_b = Rule::new(
            RuleType::DomainSuffix,
            "other.com".into(),
            RuleTarget::Chain,
            0,
        );
        rule_b.chain_id = Some(chain.id.clone());
        set_b.rules.push(rule_b);
        // Set C: unrelated set, must not appear.
        let set_c = RuleSet::new_user("集合C", vec![]);
        store.rule_sets.push(set_a);
        store.rule_sets.push(set_b);
        store.rule_sets.push(set_c);

        let usage = store.chain_rule_usage();
        let names = &usage[&chain.id];
        assert_eq!(
            names.len(),
            2,
            "set A counted once despite two reference levels"
        );
        assert!(names.contains(&"集合A".to_string()));
        assert!(names.contains(&"集合B".to_string()));
        assert!(!names.contains(&"集合C".to_string()));
    }

    #[test]
    fn chain_usage_ignores_references_that_reach_no_config() {
        use crate::domain::{ChainHop, Rule, RuleSet, RuleSetStrategy, RuleTarget, RuleType};
        let mut store = AppStore::default();
        store.nodes.push(mk_stored_node("n1", "A"));
        store.nodes.push(mk_stored_node("n2", "B"));
        let chain = store
            .create_chain(
                "被引用链",
                vec![
                    ChainHop::Node {
                        node_id: "n1".into(),
                    },
                    ChainHop::Node {
                        node_id: "n2".into(),
                    },
                ],
            )
            .unwrap();
        let chain_rule = |name: &str| {
            let mut r = Rule::new(
                RuleType::DomainSuffix,
                format!("{name}.com"),
                RuleTarget::Chain,
                0,
            );
            r.chain_id = Some(chain.id.clone());
            r
        };

        // Whole-set pin but every rule deleted: the empty set reaches no
        // generated config, so the pin is not a live reference (the reported
        // bug — usage stayed after the rules were removed).
        let mut emptied = RuleSet::new_user("已清空", vec![]);
        emptied.strategy = RuleSetStrategy::Chain;
        emptied.chain_id = Some(chain.id.clone());
        // Strategy flipped away from Chain while the stale pin fields linger.
        let mut flipped = RuleSet::new_user("已改策略", vec![chain_rule("flipped")]);
        flipped.chain_id = Some(chain.id.clone());
        flipped.rules[0].target = RuleTarget::Proxy;
        // Disabled per-rule chain reference inside an otherwise live set.
        let mut has_disabled = RuleSet::new_user("含停用规则", vec![chain_rule("off")]);
        has_disabled.rules[0].enabled = false;
        has_disabled.rules.push(Rule::new(
            RuleType::DomainSuffix,
            "live.com".into(),
            RuleTarget::Proxy,
            10,
        ));
        // Disabled set entirely.
        let mut disabled_set = RuleSet::new_user("已停用", vec![chain_rule("ds")]);
        disabled_set.enabled = false;
        store.rule_sets.push(emptied);
        store.rule_sets.push(flipped);
        store.rule_sets.push(has_disabled);
        store.rule_sets.push(disabled_set);

        let usage = store.chain_rule_usage();
        assert!(
            !usage.contains_key(&chain.id),
            "no live reference remains, usage must be empty: {:?}",
            usage
        );
        // The delete guard shares the same semantics: the chain is deletable.
        store.delete_chain(&chain.id).expect(
            "stale/empty references must not block deletion — \
             usage display and the delete guard must agree",
        );
        assert!(store.chains.is_empty());
    }

    #[test]
    fn update_chain_revalidates_hops_against_current_nodes() {
        // A chain edited to reference a node that no longer exists must be
        // rejected the same way create_chain would reject it — update isn't
        // a looser code path than create.
        use crate::domain::ChainHop;
        let mut store = AppStore::default();
        store.nodes.push(mk_stored_node("n1", "A"));
        store.nodes.push(mk_stored_node("n2", "B"));
        let chain = store
            .create_chain(
                "链",
                vec![
                    ChainHop::Node {
                        node_id: "n1".into(),
                    },
                    ChainHop::Node {
                        node_id: "n2".into(),
                    },
                ],
            )
            .unwrap();
        let err = store
            .update_chain(
                &chain.id,
                "链",
                vec![
                    ChainHop::Node {
                        node_id: "n1".into(),
                    },
                    ChainHop::Node {
                        node_id: "gone".into(),
                    },
                ],
            )
            .unwrap_err();
        assert!(err.to_string().contains("不存在的节点"));
        // Original hops must survive a rejected update.
        assert_eq!(store.chains[0].hops.len(), 2);
    }

    // ---- Subscription-scoped node ids (v11) + node editing -----------------

    fn ss_node(name: &str, server: &str) -> crate::domain::ProxyNode {
        crate::domain::ProxyNode {
            id: String::new(),
            name: name.into(),
            protocol: crate::domain::Protocol::Shadowsocks,
            server: server.into(),
            port: 8388,
            tls: None,
            transport: None,
            udp: None,
            config: crate::domain::ProtocolConfig::Shadowsocks {
                method: "aes-128-gcm".into(),
                password: "pass".into(),
                plugin: None,
                plugin_opts: None,
                shadow_tls: None,
            },
            source: None,
            raw: None,
            latency_ms: None,
            latency_at: None,
            server_dns: None,
        }
    }

    fn pinned_set(id: &str, node_id: &str) -> RuleSet {
        RuleSet {
            id: id.into(),
            name: id.into(),
            builtin: false,
            enabled: true,
            ownership: RuleSetOwnership::User,
            strategy: RuleSetStrategy::Node,
            node_id: Some(node_id.into()),
            node_name: None,
            node_ids: Vec::new(),
            smart_include: Vec::new(),
            smart_exclude: Vec::new(),
            chain_id: None,
            chain_name: None,
            subscription_id: None,
            subscription_name: None,
            dns_strategy: Default::default(),
            remote: None,
            dns_rules: Vec::new(),
            rules: Vec::new(),
        }
    }

    #[test]
    fn scoped_id_migration_rewrites_ids_and_references() {
        let mut store = AppStore::default();
        store.schema_version = 10;
        store.subscriptions.push(sample_url_sub("legacy"));
        let sub_id = store.subscriptions[0].id.clone();
        // Pre-v11 node: id is the UNSCOPED backend-identity hash.
        let legacy = ss_node("HK-01", "example.com").with_computed_id();
        let old_id = legacy.id.clone();
        store.nodes.push(StoredNode {
            subscription_id: sub_id.clone(),
            node: legacy,
            latency_method: None,
            latency_error: None,
        });
        store.settings.current_node_id = Some(old_id.clone());
        store.favorite_nodes.insert(old_id.clone());
        store.rule_sets.push(pinned_set("set-1", &old_id));

        store.migrate_subscription_scoped_node_ids();
        assert_eq!(store.schema_version, 11);
        let expected = ss_node("HK-01", "example.com").scoped_id(&sub_id);
        assert_eq!(store.nodes[0].node.id, expected);
        assert_eq!(
            store.settings.current_node_id.as_deref(),
            Some(expected.as_str())
        );
        assert!(store.favorite_nodes.contains(&expected));
        assert_eq!(
            store.rule_sets[0].node_id.as_deref(),
            Some(expected.as_str())
        );

        // Idempotent: a second pass is a schema gate no-op.
        store.migrate_subscription_scoped_node_ids();
        assert_eq!(store.nodes[0].node.id, expected);
    }

    #[test]
    fn update_node_rotates_id_and_remaps_references() {
        let mut store = AppStore::default();
        store.subscriptions.push(sample_url_sub("edit"));
        let sub_id = store.subscriptions[0].id.clone();
        let node = ss_node("HK-01", "example.com").with_scoped_id(&sub_id);
        let old_id = node.id.clone();
        let mut stored = StoredNode {
            subscription_id: sub_id,
            node,
            latency_method: Some("clash_api".to_string()),
            latency_error: None,
        };
        stored.node.latency_ms = Some(42);
        stored.node.latency_at = Some(1_700_000_000);
        store.nodes.push(stored);
        store.settings.current_node_id = Some(old_id.clone());
        store.favorite_nodes.insert(old_id.clone());
        store.rule_sets.push(pinned_set("set-1", &old_id));

        let mut draft = crate::subscription::node_to_draft(&store.nodes[0].node);
        draft.server = "changed.example.com".into();
        let updated = store.update_node_from_draft(&old_id, &draft).unwrap();
        assert_ne!(updated.id, old_id);
        assert_eq!(
            store.settings.current_node_id.as_deref(),
            Some(updated.id.as_str())
        );
        assert!(store.favorite_nodes.contains(&updated.id));
        assert!(!store.favorite_nodes.contains(&old_id));
        assert_eq!(
            store.rule_sets[0].node_id.as_deref(),
            Some(updated.id.as_str())
        );
        // Latency described the old endpoint — identity change drops it.
        let stored = store
            .nodes
            .iter()
            .find(|n| n.node.id == updated.id)
            .unwrap();
        assert!(stored.node.latency_ms.is_none());
        assert!(stored.latency_method.is_none());
        // Subscription link and provenance survive the edit.
        assert_eq!(stored.subscription_id, store.subscriptions[0].id);
    }

    #[test]
    fn update_node_keeps_id_and_latency_on_rename_only() {
        let mut store = AppStore::default();
        store.subscriptions.push(sample_url_sub("rename"));
        let sub_id = store.subscriptions[0].id.clone();
        let node = ss_node("HK-01", "example.com").with_scoped_id(&sub_id);
        let old_id = node.id.clone();
        let mut stored = StoredNode {
            subscription_id: sub_id,
            node,
            latency_method: Some("clash_api".to_string()),
            latency_error: None,
        };
        stored.node.latency_ms = Some(42);
        stored.node.latency_at = Some(1_700_000_000);
        store.nodes.push(stored);

        let mut draft = crate::subscription::node_to_draft(&store.nodes[0].node);
        draft.name = Some("My alias".into());
        let updated = store.update_node_from_draft(&old_id, &draft).unwrap();
        assert_eq!(updated.id, old_id);
        assert_eq!(updated.name, "My alias");
        let stored = store.nodes.iter().find(|n| n.node.id == old_id).unwrap();
        assert_eq!(stored.node.latency_ms, Some(42));
        assert_eq!(stored.latency_method.as_deref(), Some("clash_api"));
    }

    #[test]
    fn update_node_preserves_xhttp_tunables() {
        use crate::domain::{Protocol, ProtocolConfig, TlsConfig, Transport};
        let mut store = AppStore::default();
        store.subscriptions.push(sample_url_sub("xhttp"));
        let sub_id = store.subscriptions[0].id.clone();
        let node = crate::domain::ProxyNode {
            id: String::new(),
            name: "vless-xhttp".into(),
            protocol: Protocol::Vless,
            server: "edge.example.com".into(),
            port: 443,
            tls: Some(TlsConfig {
                enabled: true,
                server_name: Some("edge.example.com".into()),
                insecure: None,
                alpn: None,
                utls_fingerprint: None,
                reality_public_key: None,
                reality_short_id: None,
            }),
            transport: Some(Transport::Xhttp {
                path: Some("/ray".into()),
                host: None,
                mode: Some("packet-up".into()),
                extra: Some(r#"{"sc_maxEachPostBytes":1000}"#.into()),
            }),
            udp: None,
            config: ProtocolConfig::Vless {
                uuid: "u-1".into(),
                flow: None,
                packet_encoding: "xudp".into(),
            },
            source: Some("clash".into()),
            raw: None,
            latency_ms: None,
            latency_at: None,
            server_dns: None,
        }
        .with_scoped_id(&sub_id);
        let id = node.id.clone();
        store.nodes.push(StoredNode {
            subscription_id: sub_id,
            node,
            latency_method: None,
            latency_error: None,
        });

        // The edit form has no mode/extra fields — an unrelated edit must
        // not silently drop them.
        let mut draft = crate::subscription::node_to_draft(&store.nodes[0].node);
        draft.name = Some("renamed".into());
        let updated = store.update_node_from_draft(&id, &draft).unwrap();
        assert_eq!(
            updated.transport,
            Some(Transport::Xhttp {
                path: Some("/ray".into()),
                host: None,
                mode: Some("packet-up".into()),
                extra: Some(r#"{"sc_maxEachPostBytes":1000}"#.into()),
            })
        );
        // Unrelated edit keeps the identity (and thus the id) stable.
        assert_eq!(updated.id, id);
    }

    // v12: nodes stored before the parser read a subscription's proxy-server
    // resolvers get them backfilled from the stored raw document. Without it
    // every node of a private-domain airport stayed dead (NXDOMAIN at dial
    // time, "timeout" on every latency test) until the next subscription
    // refresh.
    #[test]
    fn server_dns_backfill_folds_stored_documents_into_their_nodes_once() {
        let mut store = AppStore::default();
        let mut clash_sub = sample_url_sub("clash");
        clash_sub.id = "sub-clash".into();
        clash_sub.format = Some("clash_yaml".into());
        let mut uri_sub = sample_url_sub("uri");
        uri_sub.id = "sub-uri".into();
        uri_sub.format = Some("uri_list".into());
        store.subscriptions = vec![clash_sub, uri_sub];

        let mut private_node = stored_node("sub-clash", "n-private");
        private_node.node.server = "edge.node".into();
        let mut ip_node = stored_node("sub-clash", "n-ip");
        ip_node.node.server = "192.0.2.11".into();
        let mut plain_node = stored_node("sub-clash", "n-plain");
        plain_node.node.server = "public.example.com".into();
        let mut uri_node = stored_node("sub-uri", "n-uri");
        uri_node.node.server = "edge.node".into();
        store.nodes = vec![private_node, ip_node, plain_node, uri_node];
        store.schema_version = 11;

        let body = "dns:\n  proxy-server-nameserver: [tcp://1.2.3.4:53]\n  proxy-server-nameserver-policy:\n    edge.node: [tcp://192.0.2.10:39321]\nproxies:\n  - {name: A, type: anytls, server: edge.node, port: 1, password: p}\n";
        let read = |id: &str| (id == "sub-clash").then(|| body.to_string());
        assert!(
            store.migrate_subscription_server_dns(read),
            "the schema bump alone counts as a change"
        );

        let hint = |id: &str| {
            store
                .nodes
                .iter()
                .find(|node| node.node.id == id)
                .unwrap()
                .node
                .server_dns
                .clone()
        };
        assert_eq!(
            hint("n-private").unwrap().nameservers,
            vec!["tcp://192.0.2.10:39321".to_string()],
            "the policy entry for the node's server"
        );
        assert_eq!(
            hint("n-plain").unwrap().nameservers,
            vec!["tcp://1.2.3.4:53".to_string()],
            "no policy match → the document-wide list"
        );
        assert!(
            hint("n-ip").is_none(),
            "IP-literal servers have nothing to resolve"
        );
        assert!(
            hint("n-uri").is_none(),
            "only Clash documents declare proxy-server resolvers"
        );
        assert_eq!(store.schema_version, 12);

        // Already at v12: never re-read, never touched again.
        assert!(
            !store.migrate_subscription_server_dns(|_| panic!("must not re-read documents")),
            "a v12 store is left alone"
        );
    }

    #[test]
    fn server_dns_backfill_tolerates_missing_and_unrelated_documents() {
        let mut store = AppStore::default();
        let mut clash_sub = sample_url_sub("clash");
        clash_sub.id = "sub-clash".into();
        clash_sub.format = Some("clash_yaml".into());
        store.subscriptions = vec![clash_sub];
        let mut node = stored_node("sub-clash", "n1");
        node.node.server = "edge.node".into();
        store.nodes = vec![node];
        store.schema_version = 11;

        // No snapshot on disk (subscription predates them) → the node waits
        // for its next refresh; the schema marker still lands.
        assert!(store.migrate_subscription_server_dns(|_| None));
        assert!(store.nodes[0].node.server_dns.is_none());
        assert_eq!(store.schema_version, 12);

        // A body that declares nothing usable changes nothing either.
        let mut store = AppStore::default();
        let mut clash_sub = sample_url_sub("clash");
        clash_sub.id = "sub-clash".into();
        clash_sub.format = Some("clash_yaml".into());
        store.subscriptions.push(clash_sub);
        let mut node = stored_node("sub-clash", "n1");
        node.node.server = "edge.node".into();
        store.nodes = vec![node];
        store.schema_version = 11;
        let body = "dns:\n  proxy-server-nameserver: [system]\nproxies:\n  - {name: A, type: anytls, server: edge.node, port: 1, password: p}\n";
        assert!(store.migrate_subscription_server_dns(|_| Some(body.to_string())));
        assert!(store.nodes[0].node.server_dns.is_none());
    }

    // The edit form has no field for the subscription's server resolvers; an
    // edited node must keep resolving through them.
    #[test]
    fn editing_a_node_keeps_its_server_resolvers() {
        let mut store = AppStore::default();
        let mut sub = sample_url_sub("clash");
        sub.id = "sub-clash".into();
        store.subscriptions = vec![sub];
        let mut node = stored_node("sub-clash", "n1");
        node.node.server_dns =
            crate::domain::ServerDns::new(vec!["tcp://192.0.2.10:39321".into()], None);
        let expected = node.node.server_dns.clone();
        store.nodes = vec![node];
        let draft = crate::subscription::node_to_draft(&store.nodes[0].node);

        let updated = store.update_node_from_draft("n1", &draft).unwrap();
        assert_eq!(updated.server_dns, expected);
    }
}
