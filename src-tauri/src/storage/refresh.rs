//! Reconcile a single provider's refresh before replacing its stored rows.
use super::store::{remap_all_refs, AppStore, StoredNode};
use crate::domain::{Protocol, ProtocolConfig, ProxyNode};
use std::collections::{HashMap, HashSet};

fn normalized_id(node: &ProxyNode, sub: &str) -> Option<String> {
    if let ProtocolConfig::Shadowsocks {
        method, password, ..
    } = &node.config
    {
        if password.contains('%') && method.starts_with("2022-") {
            let decoded = crate::subscription::normalize_ss_password(method, password).ok()?;
            let mut fixed = node.clone();
            if let ProtocolConfig::Shadowsocks { password, .. } = &mut fixed.config {
                *password = decoded;
            }
            return Some(fixed.scoped_id(sub));
        }
    }
    Some(node.scoped_id(sub))
}

#[derive(Default)]
struct Index {
    names: HashMap<String, Option<usize>>,
    backends: HashMap<String, Option<usize>>,
}

impl Index {
    fn add(&mut self, name: &str, backend: &str, index: usize) {
        for (map, key) in [(&mut self.names, name), (&mut self.backends, backend)] {
            map.entry(key.to_owned())
                .and_modify(|slot| *slot = None)
                .or_insert(Some(index));
        }
    }
    fn unique(&self, name: &str, backend: &str, i: usize) -> bool {
        self.names.get(name) == Some(&Some(i)) && self.backends.get(backend) == Some(&Some(i))
    }
}

// Reapply only differences from the previous provider document. In particular,
// an edited label must not freeze the provider's endpoint or protocol fields.
fn rebase(base: &ProxyNode, local: &ProxyNode, fresh: &mut ProxyNode) {
    if base.protocol != fresh.protocol || local.protocol != base.protocol {
        return;
    }
    if local.name != base.name {
        fresh.name.clone_from(&local.name);
    }
    if local.server == base.server
        && local.port == base.port
        && local.tls == base.tls
        && local.transport == base.transport
        && local.config == base.config
        && local.udp == base.udp
    {
        return;
    }
    fn merge(base: &serde_json::Value, local: &serde_json::Value, fresh: &mut serde_json::Value) {
        if base == local {
            return;
        }
        if let (Some(b), Some(l), Some(f)) =
            (base.as_object(), local.as_object(), fresh.as_object_mut())
        {
            for k in b.keys() {
                if !l.contains_key(k) {
                    f.remove(k);
                }
            }
            for (k, v) in l {
                if let Some(previous) = b.get(k) {
                    if previous != v {
                        merge(
                            previous,
                            v,
                            f.entry(k.clone()).or_insert(serde_json::Value::Null),
                        );
                    }
                } else {
                    f.insert(k.clone(), v.clone());
                }
            }
        } else {
            *fresh = local.clone();
        }
    }
    let mut value = serde_json::json!(fresh);
    let mut b = serde_json::json!(base);
    let mut l = serde_json::json!(local);
    for key in [
        "id",
        "raw",
        "latency_ms",
        "latency_at",
        "source",
        "server_dns",
    ] {
        b[key] = serde_json::Value::Null;
        l[key] = serde_json::Value::Null;
    }
    merge(&b, &l, &mut value);
    if let Ok(mut edited) = serde_json::from_value::<ProxyNode>(value) {
        // The provider's raw outbound would bypass edited modeled fields.
        edited.raw = None;
        *fresh = edited;
    }
}

pub(super) fn reconcile(
    store: &mut AppStore,
    sub: &str,
    nodes: &mut Vec<ProxyNode>,
) -> Vec<StoredNode> {
    let key = |id: &str| format!("{sub}|{id}");
    let mut manual = Vec::new();
    let mut old = Vec::new();
    let mut before = Index::default();
    let mut after = Index::default();
    let mut occupied = HashSet::new();
    let mut shared = HashSet::new();
    for row in &store.nodes {
        if !occupied.insert(row.node.id.clone()) {
            shared.insert(row.node.id.clone());
        }
        if row.subscription_id != sub {
            continue;
        }
        let k = key(&row.node.id);
        if store.appended_node_ids.contains(&k) {
            manual.push(row.clone());
            continue;
        }
        let source = store.node_override_bases.get(&k).unwrap_or(&row.node);
        let backend = normalized_id(source, sub).unwrap_or_default();
        before.add(&source.name, &backend, old.len());
        old.push((&row.node.id, source, backend));
    }
    let manual_ids: HashMap<_, _> = manual
        .iter()
        .map(|row| (row.node.id.as_str(), &row.node))
        .collect();
    nodes.retain(|n| !store.deleted_node_ids.contains(&key(&n.id)));
    let mut incoming = HashSet::new();
    for (i, n) in nodes.iter().enumerate() {
        incoming.insert(n.id.as_str());
        after.add(&n.name, &n.scoped_id(sub), i);
    }
    let mut map = HashMap::new();
    for (i, (id, source, backend)) in old.into_iter().enumerate() {
        if backend.is_empty()
            || source.name.trim().is_empty()
            || source.protocol == Protocol::Unknown
            || shared.contains(id)
            || incoming.contains(id.as_str())
            || !before.unique(&source.name, &backend, i)
            || source.scoped_id(sub) != *id
        {
            continue;
        }
        let equivalent = after.backends.get(&backend);
        let Some(&Some(j)) = equivalent.or_else(|| after.names.get(&source.name)) else {
            continue;
        };
        let n = &nodes[j];
        if occupied.contains(&n.id)
            || n.protocol != source.protocol
            || n.id != n.scoped_id(sub)
            || !after.unique(&n.name, &n.id, j)
            || store.node_overrides.contains_key(&key(&n.id))
            || store.node_override_bases.contains_key(&key(&n.id))
            || store.settings.node_core_overrides.contains_key(&n.id)
        {
            continue;
        }
        if equivalent.is_none() {
            // A unique name alone is insufficient if both endpoint and credentials changed.
            if before.backends.contains_key(&n.id)
                || (n.server != source.server && n.config != source.config)
                || backend != *id
            {
                continue;
            }
        } else if n.name != source.name
            && (before.names.contains_key(&n.name) || after.names.contains_key(&source.name))
        {
            continue;
        }
        map.insert(id.clone(), n.id.clone());
    }
    if !map.is_empty() {
        let scoped = map
            .iter()
            .map(|(a, b)| ((sub.to_owned(), a.clone()), b.clone()))
            .collect();
        remap_all_refs(store, &map, &scoped);
    }
    let mut matched_manual = HashSet::new();
    for n in nodes {
        if let Some(local) = manual_ids.get(n.id.as_str()) {
            matched_manual.insert(n.id.clone());
            n.clone_from(local);
            continue;
        }
        let k = key(&n.id);
        if let (Some(local), Some(base)) = (
            store.node_overrides.get_mut(&k),
            store.node_override_bases.get_mut(&k),
        ) {
            let provider = n.clone();
            rebase(base, local, n);
            *base = provider;
            *local = n.clone();
        }
    }
    manual.retain(|row| !matched_manual.contains(&row.node.id));
    manual
}
