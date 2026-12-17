use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// How a [`NodePool`] selects its member nodes.
/// `Explicit` and `Keyword` retain their original wire representation; `Subscription`
/// follows all nodes belonging to a selected subscription as it refreshes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum PoolMode {
    /// Fixed set of stable node ids. Never changes on subscription refresh.
    Explicit { node_ids: Vec<String> },
    /// Dynamic keyword filter, re-evaluated against the current node list
    /// every time a config is built (same semantics as `Rule::smart_include`
    /// / `smart_exclude`).
    Keyword {
        #[serde(default)]
        include: Vec<String>,
        #[serde(default)]
        exclude: Vec<String>,
    },
    /// All nodes owned by one subscription. Membership updates with refreshes.
    Subscription { subscription_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PoolSelection {
    pub automatic: bool,
    pub allow_exit: bool,
    pub monitor: bool,
    pub cooldown_minutes: u16,
}

impl Default for PoolSelection {
    fn default() -> Self {
        Self { automatic: false, allow_exit: false, monitor: true, cooldown_minutes: 30 }
    }
}

/// Named, reusable node pool. Referenced by [`ProxyChain`] hops and (later)
/// by `Rule`/`RuleSet` as a routing target, so multiple rules can share one
/// pool definition instead of repeating keyword filters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodePool {
    pub id: String,
    pub name: String,
    pub mode: PoolMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<PoolSelection>,
    /// Runtime-only exclusions, populated on configuration copies.
    #[serde(skip)]
    pub excluded: std::collections::HashMap<String, &'static str>,
}

impl NodePool {
    pub fn new(name: &str, mode: PoolMode) -> Self {
        let id = Self::generate_id(name);
        Self {
            id,
            name: name.trim().to_string(),
            mode,
            selection: None,
            excluded: Default::default(),
        }
    }

    /// `pool-<hash>` — disjoint from node ids (`ProxyNode::compute_id` is bare
    /// hex) and from chain ids (`chain-` prefix), so tag spaces never collide.
    fn generate_id(name: &str) -> String {
        let mut h = Sha256::new();
        h.update(name.as_bytes());
        h.update(b"|");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        h.update(nanos.to_le_bytes());
        // Extra entropy so rapid creates don't collide (mirrors RuleSet::new_user).
        h.update(std::process::id().to_le_bytes());
        format!("pool-{}", hex::encode(&h.finalize()[..10]))
    }

    /// Selector/urltest outbound tag for this pool (stable, short).
    pub fn outbound_tag(&self) -> String {
        pool_outbound_tag_for_id(&self.id)
    }
}

/// Selector/urltest outbound tag for a pool id, without needing the full
/// [`NodePool`] — used where only the id is on hand (e.g. resolving a
/// [`ChainHop::Pool`] against a live-pool-id set). Must stay in sync with
/// [`NodePool::outbound_tag`], which just forwards here.
pub fn pool_outbound_tag_for_id(id: &str) -> String {
    format!("pool-{}", &id[id.len().saturating_sub(20)..])
}

/// One hop in a [`ProxyChain`] — either a single pinned node or a pool
/// (resolved to that pool's selector/urltest outbound at build time).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChainHop {
    Node { node_id: String },
    Pool { pool_id: String },
}

/// Named, ordered chain of hops. sing-box has no native "chain" object —
/// this is built into a `detour` chain: rules route to the LAST hop's
/// outbound tag (the exit the internet sees), and each hop[i ≥ 1] sets
/// `detour` to hop[i-1]'s tag, so traffic flows
/// client → hop[0] → hop[1] → … → hop[N-1] → internet. Rules reference the
/// chain by id and route to `chain_outbound_tag()` (the exit hop's tag).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyChain {
    pub id: String,
    pub name: String,
    /// Ordered hops, entry point first. Must have at least 2 hops — a
    /// single-hop chain is just a node/pool pin and should use `RuleTarget::Node`
    /// / `RuleTarget::Pool` directly instead.
    pub hops: Vec<ChainHop>,
    #[serde(default = "chain_enabled_default")]
    pub enabled: bool,
    /// Only an explicit false allows automatic renaming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_manual: Option<bool>,
}

fn chain_enabled_default() -> bool { true }

impl ProxyChain {
    pub fn new(name: &str, hops: Vec<ChainHop>) -> Self {
        let id = Self::generate_id(name);
        Self {
            id,
            name: name.trim().to_string(),
            hops,
            enabled: true,
            name_manual: None,
        }
    }

    fn generate_id(name: &str) -> String {
        let mut h = Sha256::new();
        h.update(name.as_bytes());
        h.update(b"|");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        h.update(nanos.to_le_bytes());
        h.update(std::process::id().to_le_bytes());
        format!("chain-{}", hex::encode(&h.finalize()[..10]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_mode_wire_formats_preserve_existing_variants_and_subscription_mode() {
        let explicit = PoolMode::Explicit {
            node_ids: vec!["n1".into()],
        };
        assert_eq!(
            serde_json::to_value(&explicit).unwrap(),
            serde_json::json!({"mode":"explicit","node_ids":["n1"]})
        );
        let keyword = PoolMode::Keyword {
            include: vec!["HK".into()],
            exclude: vec!["old".into()],
        };
        assert_eq!(
            serde_json::to_value(&keyword).unwrap(),
            serde_json::json!({"mode":"keyword","include":["HK"],"exclude":["old"]})
        );
        let subscription = PoolMode::Subscription {
            subscription_id: "sub-a".into(),
        };
        let wire = serde_json::to_value(&subscription).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({"mode":"subscription","subscription_id":"sub-a"})
        );
        assert!(
            matches!(serde_json::from_value::<PoolMode>(wire).unwrap(), PoolMode::Subscription { subscription_id } if subscription_id == "sub-a")
        );
    }

    #[test]
    fn pool_ids_are_disjoint_and_stable_prefix() {
        let pool = NodePool::new(
            "香港节点",
            PoolMode::Keyword {
                include: vec!["香港".into()],
                exclude: vec![],
            },
        );
        assert!(pool.id.starts_with("pool-"));
        assert!(pool.outbound_tag().starts_with("pool-"));
    }

    #[test]
    fn chain_ids_are_disjoint_from_pool_ids() {
        let chain = ProxyChain::new(
            "落地链",
            vec![
                ChainHop::Pool {
                    pool_id: "pool-abc".into(),
                },
                ChainHop::Node {
                    node_id: "node-xyz".into(),
                },
            ],
        );
        assert!(chain.id.starts_with("chain-"));
        assert_ne!(
            chain.id,
            NodePool::new("x", PoolMode::Explicit { node_ids: vec![] }).id
        );
    }

    #[test]
    fn rapid_creates_do_not_collide() {
        let a = NodePool::new("同名", PoolMode::Explicit { node_ids: vec![] });
        let b = NodePool::new("同名", PoolMode::Explicit { node_ids: vec![] });
        assert_ne!(a.id, b.id);
    }
}
