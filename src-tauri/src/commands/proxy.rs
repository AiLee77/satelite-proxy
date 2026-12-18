use crate::runtime::ProxyStatus;
use crate::smart_switch::{self, SmartSwitchNowResult};
use crate::state::AppState;
use tauri::{AppHandle, Manager, State};

#[tauri::command(async)]
pub fn get_proxy_status(app: AppHandle, state: State<'_, AppState>) -> Result<ProxyStatus, String> {
    let pending = state.is_core_transitioning() || crate::rule_apply::is_pending(&state);
    let mut status = state.proxy_status().map_err(|e| e.to_string())?;
    status.config_pending = pending || state.is_core_transitioning() || crate::rule_apply::is_pending(&state);
    AppState::schedule_kernel_selection_sync(app);
    Ok(status)
}

#[tauri::command]
pub async fn start_proxy(
    app: AppHandle,
    enable_system_proxy: Option<bool>,
) -> Result<ProxyStatus, String> {
    let resource_dir = app.path().resource_dir().ok();
    let worker_app = app.clone();
    // Default: start core only; system proxy controlled by independent switch.
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = worker_app
            .try_state::<AppState>()
            .ok_or_else(|| "app state unavailable".to_string())?;
        state
            .start_proxy(
                resource_dir.as_deref(),
                enable_system_proxy.unwrap_or(false),
            )
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("start proxy task: {e}"))?;
    crate::tray::refresh_icon(&app);
    result
}

#[tauri::command]
pub async fn set_system_proxy(app: AppHandle, enabled: bool) -> Result<ProxyStatus, String> {
    let resource_dir = app.path().resource_dir().ok();
    let worker_app = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = worker_app
            .try_state::<AppState>()
            .ok_or_else(|| "app state unavailable".to_string())?;
        state
            .set_system_proxy(enabled, resource_dir.as_deref())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("system proxy task: {e}"))?;
    // Delegates to set_capture_mode — keep the tray's 流量接管 checkmarks in sync.
    crate::tray::refresh_icon(&app);
    result
}

/// Enable/disable TUN. Persists setting; restarts core if currently running so config applies.
#[tauri::command]
pub async fn set_tun_enabled(app: AppHandle, enabled: bool) -> Result<ProxyStatus, String> {
    let resource_dir = app.path().resource_dir().ok();
    let worker_app = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = worker_app
            .try_state::<AppState>()
            .ok_or_else(|| "app state unavailable".to_string())?;
        state
            .set_tun_enabled(enabled, resource_dir.as_deref())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("TUN task: {e}"))?;
    // Delegates to set_capture_mode — keep the tray's 流量接管 checkmarks in sync.
    crate::tray::refresh_icon(&app);
    result
}

/// Add the current user's installed UWP/AppContainer packages to Windows'
/// loopback exemption list (Store apps cannot reach 127.0.0.1 otherwise);
/// same step v2rayN exposes. One UAC prompt; never clears existing entries.
#[tauri::command]
pub async fn enable_uwp_loopback(
    state: State<'_, AppState>,
) -> Result<crate::uwp_loopback::UwpLoopbackResult, String> {
    // AppState's dir already follows portable mode, so the helper's result
    // file lands in the installed/portable data root, never %LOCALAPPDATA%.
    let app_data_dir = state.app_data_dir.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        crate::uwp_loopback::enable(&app_data_dir).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("UWP loopback task: {error}"))?;
    if let Ok(summary) = &result {
        crate::app_log::info(
            "system_proxy",
            format!(
                "UWP loopback exemptions: {} packages, {} applied, {} failed",
                summary.packages, summary.applied, summary.failed
            ),
        );
    }
    result
}

/// Traffic capture: `off` | `system` | `tun` (mutually exclusive).
///
/// Async + spawn_blocking so the webview IPC is not stuck on a sync command
/// while TUN restart / service stop runs for seconds.
#[tauri::command]
pub async fn set_capture_mode(app: AppHandle, mode: String) -> Result<ProxyStatus, String> {
    let resource_dir = app.path().resource_dir().ok();
    let worker_app = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = worker_app
            .try_state::<AppState>()
            .ok_or_else(|| "app state unavailable".to_string())?;
        state
            .set_capture_mode(&mode, resource_dir.as_deref())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("capture mode task: {e}"))?;
    // UI-side switches must re-check the tray's 流量接管 submenu items;
    // without this the tray keeps showing the mode chosen before the switch.
    crate::tray::refresh_icon(&app);
    result
}

/// Switch outbound mode: rule | global | direct. Restarts core when running.
#[tauri::command]
pub async fn set_outbound_mode(app: AppHandle, mode: String) -> Result<ProxyStatus, String> {
    let mode = crate::domain::OutboundMode::parse(&mode)
        .ok_or_else(|| "mode must be rule | global | direct".to_string())?;
    let resource_dir = app.path().resource_dir().ok();
    let worker_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = worker_app
            .try_state::<AppState>()
            .ok_or_else(|| "app state unavailable".to_string())?;
        state
            .set_outbound_mode(mode, resource_dir.as_deref())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("outbound mode task: {e}"))?
}

#[tauri::command]
pub async fn stop_proxy(app: AppHandle) -> Result<ProxyStatus, String> {
    let worker_app = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let state = worker_app
            .try_state::<AppState>()
            .ok_or_else(|| "app state unavailable".to_string())?;
        state.stop_proxy().map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("stop proxy task: {e}"))?;
    crate::tray::refresh_icon(&app);
    result
}

#[tauri::command]
pub async fn restart_proxy(app: AppHandle) -> Result<ProxyStatus, String> {
    let resource_dir = app.path().resource_dir().ok();
    let worker_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = worker_app
            .try_state::<AppState>()
            .ok_or_else(|| "app state unavailable".to_string())?;
        state
            .restart_proxy(resource_dir.as_deref())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("restart proxy task: {e}"))?
}

/// Enable-time bootstrap: probe candidates and switch to best node once.
#[tauri::command]
pub async fn smart_switch_now(state: State<'_, AppState>) -> Result<SmartSwitchNowResult, String> {
    smart_switch::select_best_now(&state).await
}

/// Set current node: persist + hot-switch via clash_api when running.
#[tauri::command]
pub async fn set_current_node_live(app: AppHandle, node_id: String) -> Result<ProxyStatus, String> {
    let worker_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = worker_app
            .try_state::<AppState>()
            .ok_or_else(|| "app state unavailable".to_string())?;
        state.select_manual_node(&worker_app, &node_id).map_err(|e| e.to_string())?;
        get_proxy_status(worker_app.clone(), state)
    })
    .await
    .map_err(|e| format!("live node selection task: {e}"))?
}
