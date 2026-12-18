//! Network diagnostics surfaced to the UI. Detection only — never mutates
//! system network settings. See `core::macos_net` for the rationale.

use crate::services::exit_ip::{probe, ExitIpInfo};
use crate::services::ip_metadata::{self, IpMetadata};
use crate::state::AppState;
use tauri::State;

#[derive(Debug, Clone, serde::Serialize)]
pub struct NetworkDiagnosticsResult {
    /// Empty when nothing was detected (or the platform isn't supported).
    pub issues: Vec<DiagnosticIssue>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DiagnosticIssue {
    pub id: String,
    pub issue: String,
    pub suggestion: String,
}

/// Run best-effort network diagnostics (currently: TUN-bypassing system DNS,
/// macOS only). Never modifies system settings — UI-facing detection only.
#[tauri::command]
pub fn diagnose_network() -> NetworkDiagnosticsResult {
    #[cfg(target_os = "macos")]
    let issues = crate::core::macos_net::diagnose_system_dns_bypass()
        .into_iter()
        .map(|diag| DiagnosticIssue {
            id: "dns-bypasses-tun".into(),
            issue: diag.issue,
            suggestion: diag.suggestion,
        })
        .collect();

    #[cfg(not(target_os = "macos"))]
    let issues = Vec::new();

    NetworkDiagnosticsResult { issues }
}

/// Dashboard network-probe card: exit-IP half of the probe. Races a few
/// public IP APIs through the core's mixed inbound when the core is running
/// (Rule/Global mode) — the answer is the current exit; through Direct mode
/// or with the core stopped it goes direct and reports the machine's own
/// public IP instead. See `services::exit_ip`.
#[tauri::command]
pub async fn check_exit_ip(state: State<'_, AppState>) -> Result<ExitIpInfo, String> {
    let status = state.proxy_status().map_err(|e| e.to_string())?;
    if status.config_apply_failed || state.is_core_transitioning() || crate::rule_apply::is_pending(&state) {
        return Err("配置尚未生效，暂停出口测量".into());
    }
    let via_proxy = status.running && status.outbound_mode != "direct";
    probe(status.mixed_port, via_proxy).await
}

/// Exit-IP details (organization / ASN / network type / risk flags) from
/// fixed public HTTPS sources, queried on demand only — nothing runs in the
/// background. Results are cached per address for a few minutes.
#[tauri::command(async)]
pub async fn check_ip_metadata(ip: String) -> Result<IpMetadata, String> {
    let ip = ip_metadata::validate_ip(&ip)?;
    let key = ip.to_string();
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<Vec<(String, std::time::Instant, IpMetadata)>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    if let Ok(entries) = cache.lock() {
        if let Some((_, at, value)) = entries.iter().find(|(address, _, _)| address == &key) {
            // "unknown"/"isp" network types are re-checked sooner.
            let ttl = if matches!(value.network_type, "unknown" | "isp") {
                300
            } else {
                1800
            };
            if at.elapsed().as_secs() < ttl {
                return Ok(value.clone());
            }
        }
    }
    let value = ip_metadata::query(ip, ()).await?;
    if let Ok(mut entries) = cache.lock() {
        entries.retain(|(address, _, _)| address != &key);
        if entries.len() >= 64 {
            entries.remove(0);
        }
        entries.push((key, std::time::Instant::now(), value.clone()));
    }
    Ok(value)
}

/// One batch of service reachability checks (Settings → 应用 → 服务状态),
/// on demand only. Goes through the running core's mixed inbound so the
/// answer reflects the user's rules and current exit; direct otherwise.
#[tauri::command]
pub async fn check_service_status(
    state: State<'_, AppState>,
    ids: Vec<String>,
) -> Result<crate::services::service_status::ServiceStatusBatch, String> {
    let status = state.proxy_status().map_err(|e| e.to_string())?;
    let via_proxy = status.running && status.outbound_mode != "direct";
    let (specs, unknown_ids) = crate::services::service_status::select_services(&ids);
    let results =
        crate::services::service_status::probe_services(specs, status.mixed_port, via_proxy).await;
    crate::app_log::info(
        "diagnostics",
        format!(
            "service status: {} checked via {}",
            results.len(),
            if via_proxy { "core" } else { "direct" }
        ),
    );
    Ok(crate::services::service_status::ServiceStatusBatch {
        results,
        via_proxy,
        unknown_ids,
    })
}
