use crate::{control, helper, tray, xray};

#[tauri::command]
fn get_bypass_settings() -> Result<vpn_core::profile::Bypass, String> {
    vpn_core::read_bypass()
}

#[tauri::command]
fn set_bypass_settings(
    bittorrent: bool,
    entries: Vec<String>,
) -> Result<vpn_core::profile::Bypass, String> {
    let bypass = vpn_core::profile::Bypass {
        bittorrent,
        entries,
    }
    .validated()?;
    // Packaged app: Contents/MacOS/VPNClient, databases in Contents/Resources (absent in development builds).
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent()?.parent().map(|c| c.join("Resources")))
    {
        vpn_core::check_geo_entries(&bypass.entries, &dir)?;
    }
    vpn_core::write_bypass(bypass)
}

#[tauri::command]
fn list_geo_lists() -> Result<serde_json::Value, String> {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent()?.parent().map(|c| c.join("Resources")));
    match dir {
        Some(dir) => vpn_core::geo_lists(&dir),
        None => Ok(serde_json::json!({"geoip": [], "geosite": []})),
    }
}

#[tauri::command]
fn get_log_level() -> Result<String, String> {
    helper::log_level()
}

#[tauri::command]
fn set_log_level(verbose: bool) -> Result<String, String> {
    helper::set_log_level(if verbose { "info" } else { "warning" })
}

#[tauri::command]
fn vpn_stats() -> Result<serde_json::Value, String> {
    helper::stats()
}

#[tauri::command]
fn build_info() -> String {
    format!(
        "v{} · сборка {}",
        env!("CARGO_PKG_VERSION"),
        env!("VPN_BUILD_STAMP")
    )
}

#[tauri::command]
async fn import_profiles(
    text: String,
    name: Option<String>,
) -> Result<Vec<serde_json::Value>, String> {
    // A subscription link is fetched over the network; keep that off the UI thread.
    tauri::async_runtime::spawn_blocking(move || vpn_core::import_profiles(&text, name.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
fn list_imported_profiles() -> Result<Vec<serde_json::Value>, String> {
    vpn_core::list_imported_profiles()
}
#[tauri::command]
fn rename_imported_profile(id: String, name: String) -> Result<(), String> {
    vpn_core::rename_imported_profile(&id, &name)
}
#[tauri::command]
fn delete_imported_profile(id: String) -> Result<(), String> {
    vpn_core::delete_imported_profile(&id)
}
#[tauri::command]
fn connect_imported_profile(
    state: tauri::State<'_, xray::XrayState>,
    tray: tauri::State<'_, tray::TrayStatus>,
    control: tauri::State<'_, control::ControlState>,
    id: String,
) -> Result<String, String> {
    let _guard = control
        .operation
        .lock()
        .map_err(|_| "Управление VPN недоступно")?;
    xray::connect_imported_inner(&state, &tray, &id)
}
pub fn main() {
    tauri::Builder::default()
        .setup(|app| {
            tray::install(app)?;
            control::start(app.handle().clone()).map_err(std::io::Error::other)?;
            Ok(())
        })
        .manage(vpn_core::probe::start())
        .manage(xray::XrayState::default())
        .manage(control::ControlState::default())
        .invoke_handler(tauri::generate_handler![
            tray::get_vpn_mode,
            build_info,
            vpn_stats,
            list_geo_lists,
            get_log_level,
            set_log_level,
            get_bypass_settings,
            set_bypass_settings,
            xray::xray_stop,
            import_profiles,
            list_imported_profiles,
            rename_imported_profile,
            delete_imported_profile,
            connect_imported_profile,
            crate::groups::list_profile_groups,
            crate::groups::create_profile_group,
            crate::groups::rename_profile_group,
            crate::groups::delete_profile_group,
            crate::groups::move_profile_to_group,
            crate::probes::get_probe_results,
            crate::probes::probe_now,
            crate::probes::get_exit_ip,
            control::select_mcp_profile,
            control::get_mcp_profile
        ])
        .run(tauri::generate_context!())
        .expect("failed to start VPN Client");
}
