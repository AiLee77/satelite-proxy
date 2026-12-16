//! On-demand service reachability checks (Settings → 应用 → 服务状态).
//!
//! A fixed list of well-known services is probed in one batch, through the
//! core's mixed inbound when it is running (so the answer reflects the
//! user's rules and current exit), otherwise direct. Nothing runs in the
//! background: the frontend asks for a batch when the user opens the view.

use serde::Serialize;
use std::time::{Duration, Instant};

pub struct ServiceSpec {
    pub id: &'static str,
    /// i18n key suffix on the frontend (`services.<id>`).
    pub url: &'static str,
    /// `connectivity`: a small 204/2xx endpoint is expected (captive portals
    /// answer otherwise). `http`: a 2xx/3xx response (or 401/403, i.e. the
    /// service is there but refuses a bare client) counts as reachable;
    /// the status code is reported as is.
    pub kind: ServiceKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ServiceKind {
    Connectivity,
    Http,
}

/// Placeholder hosts only — no credentials, no user data in these URLs.
pub const SERVICES: &[ServiceSpec] = &[
    ServiceSpec {
        id: "google",
        url: "https://www.google.com/generate_204",
        kind: ServiceKind::Connectivity,
    },
    ServiceSpec {
        id: "github",
        url: "https://github.com",
        kind: ServiceKind::Http,
    },
    ServiceSpec {
        id: "youtube",
        url: "https://www.youtube.com",
        kind: ServiceKind::Http,
    },
    ServiceSpec {
        id: "chatgpt",
        url: "https://chatgpt.com",
        kind: ServiceKind::Http,
    },
    ServiceSpec {
        id: "telegram",
        url: "https://web.telegram.org",
        kind: ServiceKind::Http,
    },
    ServiceSpec {
        id: "wikipedia",
        url: "https://www.wikipedia.org",
        kind: ServiceKind::Http,
    },
    ServiceSpec {
        id: "cloudflare",
        url: "https://www.cloudflare.com/cdn-cgi/trace",
        kind: ServiceKind::Http,
    },
    ServiceSpec {
        id: "apple",
        url: "https://www.apple.com/library/test/success.html",
        kind: ServiceKind::Connectivity,
    },
];

/// Whether an HTTP status counts as "the service answered".
pub fn reachable(kind: ServiceKind, code: u16) -> bool {
    match kind {
        ServiceKind::Connectivity => (200..300).contains(&code),
        ServiceKind::Http => (200..400).contains(&code) || code == 401 || code == 403,
    }
}

const TIMEOUT: Duration = Duration::from_secs(6);
const MAX_BODY: u64 = 64 * 1024;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStatus {
    pub id: String,
    /// `None` = no HTTP response at all (DNS, TCP, TLS or timeout failure).
    pub ok: Option<bool>,
    pub http_status: Option<u16>,
    pub latency_ms: u64,
    pub error: Option<String>,
    /// false = probed direct (core stopped or direct outbound mode).
    pub via_proxy: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStatusBatch {
    pub results: Vec<ServiceStatus>,
    pub via_proxy: bool,
    pub unknown_ids: Vec<String>,
}

/// Validate the requested ids: unknown ones are reported, not probed. An
/// empty list means "every service".
pub fn select_services(ids: &[String]) -> (Vec<&'static ServiceSpec>, Vec<String>) {
    let wanted: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut specs: Vec<&'static ServiceSpec> = Vec::new();
    let mut unknown = Vec::new();
    for id in &wanted {
        match SERVICES.iter().find(|s| s.id == *id) {
            Some(spec) => {
                if !specs.iter().any(|s| s.id == spec.id) {
                    specs.push(spec);
                }
            }
            None => unknown.push(id.to_string()),
        }
    }
    if wanted.is_empty() {
        specs = SERVICES.iter().collect();
    }
    (specs, unknown)
}

/// Blocking single probe (ureq; never the async client on this thread).
pub fn probe_one(spec: &ServiceSpec, mixed_port: u16, via_proxy: bool) -> ServiceStatus {
    probe_one_result(spec, mixed_port, via_proxy).unwrap_or_else(|e| ServiceStatus {
        id: spec.id.to_string(),
        ok: None,
        http_status: None,
        latency_ms: 0,
        error: Some(e),
        via_proxy,
    })
}

fn probe_one_result(
    spec: &ServiceSpec,
    mixed_port: u16,
    via_proxy: bool,
) -> Result<ServiceStatus, String> {
    let started = Instant::now();
    let mut builder = ureq::AgentBuilder::new()
        .timeout(TIMEOUT)
        .user_agent("Mozilla/5.0 (Satelite)");
    if via_proxy {
        let proxy = ureq::Proxy::new(format!("http://127.0.0.1:{mixed_port}"))
            .map_err(|e| format!("proxy: {e}"))?;
        builder = builder.proxy(proxy);
    }
    let agent = builder.build();
    let response = agent.get(spec.url).call();
    let latency = started.elapsed().as_millis() as u64;
    let mut status = ServiceStatus {
        id: spec.id.to_string(),
        ok: None,
        http_status: None,
        latency_ms: latency,
        error: None,
        via_proxy,
    };
    match response {
        Ok(resp) => {
            let code = resp.status();
            status.http_status = Some(code);
            status.ok = Some(reachable(spec.kind, code));
            // Drain a little so the connection is closed cleanly.
            let mut reader = resp.into_reader();
            let mut sink = vec![0u8; MAX_BODY as usize];
            let _ = reader.read(&mut sink[..1024]);
        }
        Err(ureq::Error::Status(code, _)) => {
            status.http_status = Some(code);
            // ureq only lands here for 4xx/5xx.
            status.ok = Some(reachable(spec.kind, code));
        }
        Err(e) => {
            let text = e.to_string();
            status.error = Some(if text.len() > 160 {
                format!("{}…", &text[..160])
            } else {
                text
            });
        }
    }
    Ok(status)
}

/// Probe a batch concurrently (bounded), on blocking workers.
pub async fn probe_services(
    specs: Vec<&'static ServiceSpec>,
    mixed_port: u16,
    via_proxy: bool,
) -> Vec<ServiceStatus> {
    let mut handles = Vec::with_capacity(specs.len());
    for spec in specs {
        handles.push(tauri::async_runtime::spawn_blocking(move || {
            probe_one(spec, mixed_port, via_proxy)
        }));
    }
    let mut out = Vec::with_capacity(handles.len());
    for handle in handles {
        match handle.await {
            Ok(value) => out.push(value),
            Err(e) => {
                out.push(ServiceStatus {
                    id: String::new(),
                    ok: None,
                    http_status: None,
                    latency_ms: 0,
                    error: Some(format!("probe task: {e}")),
                    via_proxy,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_reports_unknown_ids_and_all_by_default() {
        let (all, unknown) = select_services(&[]);
        assert_eq!(all.len(), SERVICES.len());
        assert!(unknown.is_empty());
        let (some, unknown) = select_services(&["github".into(), "nope".into(), "github".into()]);
        assert_eq!(some.len(), 1);
        assert_eq!(some[0].id, "github");
        assert_eq!(unknown, vec!["nope".to_string()]);
    }

    #[test]
    fn classification_follows_the_service_kind() {
        let ok = reachable;
        assert!(ok(ServiceKind::Connectivity, 204));
        assert!(ok(ServiceKind::Connectivity, 200));
        assert!(!ok(ServiceKind::Connectivity, 302));
        assert!(ok(ServiceKind::Http, 200));
        assert!(ok(ServiceKind::Http, 301));
        assert!(ok(ServiceKind::Http, 403));
        assert!(!ok(ServiceKind::Http, 500));
        assert!(!ok(ServiceKind::Http, 404));
    }

    #[test]
    fn loopback_listener_counts_as_reachable_http_service() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(1) {
                let mut stream = stream.unwrap();
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        let spec = ServiceSpec {
            id: "local",
            url: Box::leak(format!("http://127.0.0.1:{port}/").into_boxed_str()),
            kind: ServiceKind::Http,
        };
        let result = probe_one(&spec, port, false);
        assert_eq!(result.ok, Some(true));
        assert_eq!(result.http_status, Some(200));
        assert!(result.error.is_none());
    }

    #[test]
    fn refused_connection_is_a_failure_with_a_reason() {
        let spec = ServiceSpec {
            id: "closed",
            url: "http://127.0.0.1:9/",
            kind: ServiceKind::Http,
        };
        let result = probe_one(&spec, 9, false);
        assert_eq!(result.ok, None);
        assert!(result.error.is_some());
    }
}
