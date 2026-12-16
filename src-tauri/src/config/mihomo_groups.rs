//! Custom Mihomo policy groups appended to the generated config (C7/C8,
//! "scheme two"): the app's own groups, rules and rule-providers stay the
//! source of routing; a user INI only *adds* groups.
//!
//! Only `custom_proxy_group` lines of a subconverter-style INI are read:
//! `name`type`member`member…[`url`interval[,timeout[,tolerance]]]`. Members
//! are `[]Group` references (other custom groups, `DIRECT`, `REJECT`, or the
//! app's `proxy` group) or regular expressions matched against node *names*.
//! Everything else in the INI (ruleset lines, other keys) and the YAML
//! override are stored verbatim and ignored here.

use serde::{Deserialize, Serialize};
use serde_yaml::{Mapping, Value};

/// INI size bound (same as the full-template feature this store field came from).
pub const MAX_INI_BYTES: usize = 512 * 1024;
pub const MAX_GROUPS: usize = 128;

/// Group names the app itself emits; a custom group may not shadow them.
pub const RESERVED_NAMES: &[&str] = &["DIRECT", "REJECT", "GLOBAL", "proxy"];
/// Prefix of the app's per-rule-set / smart pools (`smart-<id>`).
pub const RESERVED_PREFIX: &str = "smart-";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateGroup {
    pub name: String,
    /// select | url-test | fallback | load-balance
    pub kind: String,
    /// `[]Name` references or regular expressions, in order.
    pub members: Vec<String>,
    /// Probe URL / interval (seconds) for the automatic kinds.
    pub url: Option<String>,
    pub interval: Option<u64>,
    pub timeout_ms: Option<u64>,
    pub tolerance: Option<u64>,
}

fn text(s: &str) -> Value {
    Value::String(s.into())
}

/// Parse the `custom_proxy_group` lines. Unknown keys and lines are skipped
/// (the INI is the user's file; only groups are ours to read).
pub fn parse_groups(ini: &str) -> Result<Vec<TemplateGroup>, String> {
    if ini.len() > MAX_INI_BYTES {
        return Err("INI 模板超过大小限制".into());
    }
    let mut rows: Vec<Vec<&str>> = Vec::new();
    let mut in_custom = false;
    for line in ini.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_custom = line == "[custom]";
            continue;
        }
        if !in_custom {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if key.trim() == "custom_proxy_group" {
                rows.push(value.trim().split('`').collect());
            }
        }
    }
    if rows.len() > MAX_GROUPS {
        return Err("自定义策略组数量超过上限（128）".into());
    }
    let names: std::collections::HashSet<&str> = rows.iter().map(|r| r[0].trim()).collect();
    let mut groups = Vec::with_capacity(rows.len());
    for fields in rows {
        if fields.len() < 3 || fields[0].trim().is_empty() || fields[0].contains(',') {
            return Err(format!(
                "策略组「{}」定义无效：至少需要 名称`类型`成员",
                fields[0]
            ));
        }
        let name = fields[0].trim();
        if RESERVED_NAMES.contains(&name)
            || name.starts_with(RESERVED_PREFIX)
            || name.starts_with("filter-")
        {
            return Err(format!("策略组名称「{name}」为应用保留名称"));
        }
        if groups.iter().any(|g: &TemplateGroup| g.name == name) {
            return Err(format!("策略组名称「{name}」重复"));
        }
        let kind = fields[1].trim();
        if !["select", "url-test", "fallback", "load-balance"].contains(&kind) {
            return Err(format!("策略组「{name}」的类型 {kind} 不支持"));
        }
        let automatic = kind != "select";
        let end = if automatic {
            if fields.len() < 5 {
                return Err(format!("自动策略组「{name}」缺少探测地址或间隔"));
            }
            let _url = url::Url::parse(fields[fields.len() - 2].trim())
                .ok()
                .filter(|u| ["http", "https"].contains(&u.scheme()) && u.host_str().is_some())
                .ok_or_else(|| format!("策略组「{name}」的探测 URL 无效"))?;
            fields.len() - 2
        } else {
            fields.len()
        };
        let mut members = Vec::new();
        for expr in &fields[2..end] {
            let expr = expr.trim();
            if expr.is_empty() {
                continue;
            }
            if let Some(reference) = expr.strip_prefix("[]") {
                let reference = reference.trim();
                if reference != name && names.contains(reference) {
                    // forward references to a group defined later are fine
                } else if !["DIRECT", "REJECT", "proxy"].contains(&reference)
                    && !names.contains(reference)
                {
                    return Err(format!("策略组「{name}」引用了不存在的组「{reference}」"));
                }
                if reference == name {
                    return Err(format!("策略组「{name}」引用了自己"));
                }
                members.push(expr.to_string());
            } else {
                if expr.len() > 2048 {
                    return Err("节点过滤表达式过长".into());
                }
                regex::RegexBuilder::new(expr)
                    .size_limit(2 * 1024 * 1024)
                    .build()
                    .map_err(|_| format!("策略组「{name}」的正则无效或不支持：{expr}"))?;
                members.push(expr.to_string());
            }
        }
        let (probe_url, interval, timeout_ms, tolerance) = if automatic {
            let options: Vec<&str> = fields[fields.len() - 1].split(',').collect();
            let interval = options[0]
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|v| *v > 0 && *v <= 86400)
                .ok_or_else(|| format!("策略组「{name}」的探测间隔无效"))?;
            let timeout_ms = match options.get(1) {
                Some(raw) if !raw.trim().is_empty() => Some(
                    raw.trim()
                        .parse::<u64>()
                        .ok()
                        .filter(|v| *v > 0 && *v <= 60)
                        .ok_or_else(|| format!("策略组「{name}」的探测超时无效"))?
                        * 1000,
                ),
                _ => None,
            };
            let tolerance = match options.get(2) {
                Some(raw) if !raw.trim().is_empty() => Some(
                    raw.trim()
                        .parse::<u64>()
                        .map_err(|_| format!("策略组「{name}」的容差无效"))?,
                ),
                _ => None,
            };
            (
                Some(fields[fields.len() - 2].trim().to_string()),
                Some(interval),
                timeout_ms,
                tolerance,
            )
        } else {
            (None, None, None, None)
        };
        groups.push(TemplateGroup {
            name: name.to_string(),
            kind: kind.to_string(),
            members,
            url: probe_url,
            interval,
            timeout_ms,
            tolerance,
        });
    }
    Ok(groups)
}

/// One custom group with its members resolved against the nodes of this build.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedGroup {
    pub name: String,
    pub kind: String,
    /// Emitted member names: node tags, `DIRECT`/`REJECT`, `proxy`, or other
    /// custom group names.
    pub proxies: Vec<String>,
    pub url: Option<String>,
    pub interval: Option<u64>,
    pub timeout_ms: Option<u64>,
    pub tolerance: Option<u64>,
    /// Regex members that matched no node (so the UI can say so).
    pub empty_patterns: Vec<String>,
}

/// `nodes` = (display name, emitted proxy name) of every node in the config.
pub fn resolve_groups(
    groups: &[TemplateGroup],
    nodes: &[(String, String)],
) -> Result<Vec<ResolvedGroup>, String> {
    let names: std::collections::HashSet<&str> = groups.iter().map(|g| g.name.as_str()).collect();
    let mut out = Vec::with_capacity(groups.len());
    for group in groups {
        let mut proxies: Vec<String> = Vec::new();
        let mut empty_patterns = Vec::new();
        for member in &group.members {
            if let Some(reference) = member.strip_prefix("[]") {
                proxies.push(reference.trim().to_string());
                continue;
            }
            let regex = regex::RegexBuilder::new(member)
                .size_limit(2 * 1024 * 1024)
                .build()
                .map_err(|_| format!("策略组「{}」的正则无效", group.name))?;
            let mut matched = 0;
            for (display, tag) in nodes {
                if regex.is_match(display) {
                    proxies.push(tag.clone());
                    matched += 1;
                }
            }
            if matched == 0 {
                empty_patterns.push(member.clone());
            }
        }
        let mut seen = std::collections::HashSet::new();
        proxies.retain(|p| seen.insert(p.clone()));
        // A group mihomo would refuse to load (no member) falls back to REJECT.
        if proxies.is_empty() {
            proxies.push("REJECT".into());
        }
        let _ = names;
        out.push(ResolvedGroup {
            name: group.name.clone(),
            kind: group.kind.clone(),
            proxies,
            url: group.url.clone(),
            interval: group.interval,
            timeout_ms: group.timeout_ms,
            tolerance: group.tolerance,
            empty_patterns,
        });
    }
    Ok(out)
}

/// Cycle check over `[]Group` references (mihomo rejects a cycle at load).
pub fn check_cycles(groups: &[TemplateGroup]) -> Result<(), String> {
    fn visit<'a>(
        name: &'a str,
        graph: &std::collections::HashMap<&'a str, Vec<&'a str>>,
        active: &mut std::collections::HashSet<&'a str>,
        done: &mut std::collections::HashSet<&'a str>,
    ) -> Result<(), String> {
        if done.contains(name) {
            return Ok(());
        }
        if !active.insert(name) {
            return Err("自定义策略组之间存在循环引用".into());
        }
        if let Some(children) = graph.get(name) {
            for child in children {
                visit(child, graph, active, done)?;
            }
        }
        active.remove(name);
        done.insert(name);
        Ok(())
    }
    let known: std::collections::HashSet<&str> = groups.iter().map(|g| g.name.as_str()).collect();
    let mut graph: std::collections::HashMap<&str, Vec<&str>> = std::collections::HashMap::new();
    for group in groups {
        for member in &group.members {
            if let Some(reference) = member.strip_prefix("[]") {
                if known.contains(reference) {
                    graph
                        .entry(group.name.as_str())
                        .or_default()
                        .push(reference);
                }
            }
        }
    }
    let mut done = std::collections::HashSet::new();
    for group in groups {
        visit(
            group.name.as_str(),
            &graph,
            &mut std::collections::HashSet::new(),
            &mut done,
        )?;
    }
    Ok(())
}

/// Mihomo `proxy-groups` entries for the resolved groups.
pub fn to_yaml(groups: &[ResolvedGroup]) -> Vec<Mapping> {
    groups
        .iter()
        .map(|g| {
            let mut m = Mapping::new();
            m.insert(text("name"), text(&g.name));
            m.insert(text("type"), text(&g.kind));
            m.insert(
                text("proxies"),
                Value::Sequence(g.proxies.iter().map(|p| text(p)).collect()),
            );
            if g.kind != "select" {
                m.insert(text("url"), text(g.url.as_deref().unwrap_or_default()));
                m.insert(
                    text("interval"),
                    Value::Number(g.interval.unwrap_or(300).into()),
                );
                if let Some(timeout) = g.timeout_ms {
                    m.insert(text("timeout"), Value::Number(timeout.into()));
                }
                if let Some(tolerance) = g.tolerance {
                    m.insert(text("tolerance"), Value::Number(tolerance.into()));
                }
                if g.kind == "load-balance" {
                    m.insert(text("strategy"), text("consistent-hashing"));
                }
            }
            m
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ini() -> String {
        [
            "; comment",
            "[custom]",
            "cli_ui_color = pink",
            "custom_proxy_group = 🚀 节点选择`select`[]DIRECT`[]池`(?i)香港|HK",
            "custom_proxy_group = 池`url-test`香港`.*\\d+`http://www.gstatic.com/generate_204`300,5,50",
            "custom_proxy_group = Auto`fallback`[]proxy`日本`https://cp.cloudflare.com`60",
            "ruleset = 🚀 节点选择,https://example.com/list",
        ]
        .join("\n")
    }

    fn nodes() -> Vec<(String, String)> {
        vec![
            ("香港 01".into(), "node-a".into()),
            ("HK IEPL 2".into(), "node-b".into()),
            ("日本 03".into(), "node-c".into()),
            ("US".into(), "node-d".into()),
        ]
    }

    #[test]
    fn parses_only_groups_and_keeps_other_lines_untouched() {
        let groups = parse_groups(&ini()).unwrap();
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].name, "🚀 节点选择");
        assert_eq!(groups[0].kind, "select");
        assert_eq!(groups[0].members, vec!["[]DIRECT", "[]池", "(?i)香港|HK"]);
        assert_eq!(
            groups[1].url.as_deref(),
            Some("http://www.gstatic.com/generate_204")
        );
        assert_eq!(
            (
                groups[1].interval,
                groups[1].timeout_ms,
                groups[1].tolerance
            ),
            (Some(300), Some(5000), Some(50))
        );
        assert_eq!(groups[2].members, vec!["[]proxy", "日本"]);
        assert_eq!(groups[2].interval, Some(60));
        check_cycles(&groups).unwrap();
    }

    #[test]
    fn resolves_names_to_tags_and_reports_empty_patterns() {
        let groups = parse_groups(&ini()).unwrap();
        let resolved = resolve_groups(&groups, &nodes()).unwrap();
        assert_eq!(
            resolved[0].proxies,
            vec!["DIRECT", "池", "node-a", "node-b"]
        );
        // `.*\d+` matches every node whose name ends in digits
        assert_eq!(resolved[1].proxies, vec!["node-a", "node-b", "node-c"]);
        assert_eq!(resolved[2].proxies, vec!["proxy", "node-c"]);
        let empty = parse_groups("[custom]\ncustom_proxy_group = x`select`没有这种节点").unwrap();
        let resolved = resolve_groups(&empty, &nodes()).unwrap();
        assert_eq!(resolved[0].proxies, vec!["REJECT"]);
        assert_eq!(resolved[0].empty_patterns, vec!["没有这种节点"]);
    }

    #[test]
    fn yaml_shape_follows_mihomo_fields() {
        let groups = parse_groups(&ini()).unwrap();
        let yaml = to_yaml(&resolve_groups(&groups, &nodes()).unwrap());
        assert_eq!(
            yaml[1]["url"],
            Value::String("http://www.gstatic.com/generate_204".into())
        );
        assert_eq!(yaml[1]["interval"], Value::Number(300.into()));
        assert_eq!(yaml[1]["timeout"], Value::Number(5000.into()));
        assert!(yaml[0].get(text("url")).is_none());
    }

    #[test]
    fn rejects_bad_definitions() {
        // groups live in the [custom] section; elsewhere nothing is read
        assert!(parse_groups("a`select`[]DIRECT").unwrap().is_empty());
        let ini = |body: &str| format!("[custom]\ncustom_proxy_group = {body}");
        for (body, expect) in [
            ("proxy`select`[]DIRECT", "保留"),
            ("smart-1`select`[]DIRECT", "保留"),
            ("a`select`[]nope", "不存在"),
            ("a`select`[]a", "自己"),
            ("a`select`x`b`select`[]a", "自己"),
            ("a`select`[]zz", "不存在"),
            ("a`url-test`x`http://edge.node`0", "间隔"),
            ("a`relay`x", "不支持"),
            ("a`select`(", "正则"),
        ] {
            let err = parse_groups(&ini(body)).unwrap_err();
            assert!(err.contains(expect), "{body}: {err}");
        }
        let two = parse_groups(
            "[custom]\ncustom_proxy_group = a`select`[]b\ncustom_proxy_group = b`select`[]a",
        )
        .unwrap();
        assert!(check_cycles(&two).is_err());
    }
}
