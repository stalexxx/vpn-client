use nsh_core::prelude::*;
#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
mod qr;
#[cfg(all(unix, not(target_arch = "wasm32")))]
mod control;
#[cfg(windows)]
mod windows;
#[cfg(all(unix, not(target_arch = "wasm32")))]
use std::sync::{Arc, OnceLock};

#[cfg(all(unix, not(target_arch = "wasm32")))]
fn control_state() -> &'static Arc<control::State> {
    static STATE: OnceLock<Arc<control::State>> = OnceLock::new();
    STATE.get_or_init(|| Arc::new(control::State::default()))
}

#[cfg(not(target_arch = "wasm32"))]
async fn background(work: impl FnOnce() -> String + Send + 'static) -> String {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    if let Err(error) = std::thread::Builder::new()
        .name("vpn-client-work".into())
        .spawn(move || {
            let _ = sender.send(work());
        })
    {
        return format!("Ошибка запуска операции: {error}");
    }
    receiver
        .await
        .unwrap_or_else(|_| "Ошибка выполнения операции".into())
}

#[native_module("vpnclient/native")]
fn native(registry: &mut Registry) {
    registry.module::<Vpn>();
}

#[cfg(not(target_arch = "wasm32"))]
static PROBES: std::sync::OnceLock<vpn_core::probe::ProbeHandle> = std::sync::OnceLock::new();
#[cfg(not(target_arch = "wasm32"))]
fn probes() -> &'static vpn_core::probe::ProbeHandle {
    PROBES.get_or_init(vpn_core::probe::start)
}
#[cfg(not(target_arch = "wasm32"))]
fn stop_probes() {
    if let Some(probes) = PROBES.get() {
        probes.stop();
    }
}

#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
fn browser_proxy_json() -> String {
    match vpn_core::browser_proxy::settings() {
        Ok(settings) => {
            let running = vpn_core::browser_proxy::running();
            serde_json::json!({
                "available": true,
                "connect": settings.connect,
                "proxyPort": settings.proxy_port,
                "directEnabled": settings.direct_enabled,
                "directPort": settings.direct_port,
                "running": {"direct": running.direct, "vpn": running.vpn},
            })
            .to_string()
        }
        Err(error) => serde_json::json!({"error": error}).to_string(),
    }
}
/// The proxy port when the main connect button connects the proxy rather than the VPN.
#[cfg(all(target_os = "macos", not(target_arch = "wasm32")))]
fn proxy_target() -> Result<Option<u16>, String> {
    let settings = vpn_core::browser_proxy::settings()?;
    Ok((settings.connect == vpn_core::browser_proxy::Target::Proxy).then_some(settings.proxy_port))
}
#[cfg(windows)]
fn browser_proxy_json() -> String {
    windows::browser_proxy_json()
}
#[cfg(not(any(windows, all(target_os = "macos", not(target_arch = "wasm32")))))]
fn browser_proxy_json() -> String {
    serde_json::json!({"available": false, "port": 10809, "mode": "vpn", "running": null}).to_string()
}

/// Access to the existing VPN core.
#[module]
pub struct Vpn;

#[cfg(not(target_arch = "wasm32"))]
#[module]
impl Vpn {
    /// Application version and the build timestamp.
    pub fn build_version() -> String {
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../nsh.json")).unwrap_or_default();
        let version = manifest["version"].as_str().unwrap_or("unknown");
        format!("v{version} · {}", env!("VPN_BUILD_NUMBER"))
    }
    /// Start background reachability checks for configured profiles.
    pub fn start_probes() {
        let _ = probes();
    }
    /// Request another round of reachability checks.
    pub fn probe_now() {
        probes().probe_now();
    }
    /// Read the latest TCP reachability results.
    pub fn probe_results() -> String {
        serde_json::to_string(&probes().store.snapshot()).unwrap_or_else(|_| "{}".into())
    }
    /// Find the public address through the current route.
    pub async fn exit_ip() -> String {
        #[cfg(target_os = "android")]
        return background(android::exit_ip).await;
        #[cfg(not(target_os = "android"))]
        background(|| vpn_core::probe::exit_ip().unwrap_or_else(|_| "Не удалось получить".into()))
            .await
    }
    /// Start the local control socket once, reporting conflicts with other clients.
    pub async fn start_control() -> String {
        background(|| {
            #[cfg(unix)]
            {
                match control::enabled().and_then(|enabled| if enabled { control::start(control_state().clone()) } else { Ok(()) }) {
                    Ok(()) => String::new(),
                    Err(error) => format!("MCP недоступен: {error}"),
                }
            }
            #[cfg(not(unix))]
            {
                "MCP недоступен на этой платформе".into()
            }
        })
        .await
    }
    /// Read the MCP setting and platform availability.
    pub async fn mcp_settings() -> String {
        background(|| {
            #[cfg(unix)]
            { match control::enabled() {
                Ok(enabled) => serde_json::json!({"available":true,"enabled":enabled,"active":control::active()}).to_string(),
                Err(error) => serde_json::json!({"error":error}).to_string(),
            } }
            #[cfg(not(unix))]
            { serde_json::json!({"available":false,"enabled":false}).to_string() }
        }).await
    }
    /// Enable or disable the local MCP control socket and remember the choice.
    pub async fn set_mcp_enabled(enabled: bool) -> String {
        background(move || {
            #[cfg(unix)]
            { control::set_enabled(control_state().clone(), enabled).map(|_| String::new()).unwrap_or_else(|error| format!("Ошибка MCP: {error}")) }
            #[cfg(not(unix))]
            { let _ = enabled; "MCP недоступен на этой платформе".into() }
        }).await
    }
    /// Browser proxy: whether it runs and on which local port.
    pub async fn browser_proxy_status() -> String {
        background(browser_proxy_json).await
    }
    /// Saves the proxy settings: what the connect button connects, the proxy port, and the direct proxy option with its
    /// port. The direct proxy is started or stopped to match.
    pub async fn set_browser_proxy_settings(connect: String, proxy_port: String, direct_enabled: bool, direct_port: String) -> String {
        background(move || {
            #[cfg(target_os = "macos")]
            {
                let _operation = match control_state().operation.lock() {
                    Ok(lock) => lock,
                    Err(_) => return "Ошибка: управление VPN недоступно".into(),
                };
                let result = (|| -> Result<String, String> {
                    use vpn_core::browser_proxy::{check_port, Settings, Target};
                    let connect = match connect.as_str() {
                        "vpn" => Target::Vpn,
                        "proxy" => Target::Proxy,
                        _ => return Err("Подключать: VPN или прокси".into()),
                    };
                    let settings = Settings {
                        connect,
                        proxy_port: check_port(proxy_port.trim().parse::<u32>().map_err(|_| "Порт прокси: от 1024 до 65535")?)?,
                        direct_enabled,
                        direct_port: check_port(direct_port.trim().parse::<u32>().map_err(|_| "Порт прямого прокси: от 1024 до 65535")?)?,
                    };
                    vpn_core::browser_proxy::save_settings(&settings)?;
                    vpn_core::browser_proxy::apply_direct(&settings)
                })();
                result.unwrap_or_else(|e| format!("Ошибка: {e}"))
            }
            #[cfg(windows)]
            {
                windows::set_browser_proxy_settings(&connect, &proxy_port, direct_enabled, &direct_port)
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                let _ = (connect, proxy_port, direct_enabled, direct_port);
                "Прокси для браузера доступен только на macOS и Windows".into()
            }
        })
        .await
    }
    /// Makes the direct proxy follow the saved settings. Called once when the app starts.
    pub async fn start_browser_proxy() -> String {
        background(move || {
            #[cfg(target_os = "macos")]
            {
                let _operation = match control_state().operation.lock() {
                    Ok(lock) => lock,
                    Err(_) => return String::new(),
                };
                match vpn_core::browser_proxy::settings().and_then(|s| vpn_core::browser_proxy::apply_direct(&s)) {
                    Ok(_) => String::new(),
                    Err(error) => format!("Прямой прокси не запустился: {error}"),
                }
            }
            #[cfg(windows)]
            {
                windows::start_browser_proxy()
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                String::new()
            }
        })
        .await
    }
    /// Set the server profile used by MCP requests without an explicit profile.
    pub fn select_profile(profile: String) -> String {
        #[cfg(unix)]
        {
            let p: serde_json::Value = match serde_json::from_str(&profile) {
                Ok(p) => p,
                Err(e) => return format!("Ошибка: {e}"),
            };
            let selected = if p["kind"] == "imported" {
                p["id"].as_str().map(str::to_owned)
            } else {
                None
            };
            match control_state().selected.lock() {
                Ok(mut slot) => {
                    *slot = selected;
                    String::new()
                }
                Err(_) => "Ошибка выбора профиля".into(),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = profile;
            String::new()
        }
    }
    pub async fn profiles() -> String {
        background(move || {
        let result = (|| -> Result<_, String> {
            let mut profiles = Vec::new();
            for p in vpn_core::list_imported_profiles()? {
                profiles.push(serde_json::json!({"kind":"imported", "label":format!("{} · {}", p["host"].as_str().unwrap_or("Импорт"), p["name"].as_str().unwrap_or("")), "id":p["id"], "country":p["country"]}));
            }
            Ok(profiles)
        })();
        match result { Ok(p) => serde_json::json!({"profiles":p}).to_string(), Err(e) => serde_json::json!({"error":e}).to_string() }

        }).await
    }
    /// Read-only details of one imported configuration: named fields, never its secrets.
    pub async fn profile_details(id: String) -> String {
        background(move || match vpn_core::imported_profile_details(&id) {
            Ok(details) => details.to_string(),
            Err(error) => serde_json::json!({"error": error}).to_string(),
        })
        .await
    }
    pub async fn status() -> String {
        #[cfg(target_os = "android")]
        return background(android::status).await;
        #[cfg(windows)]
        { return if windows::status() { "Подключено" } else { "Отключено" }.into(); }
        #[cfg(target_os = "macos")]
        // In proxy mode the tunnel may still be up (the switch does not stop it): connected means either runs.
        if let Ok(Some(_)) = proxy_target() {
            return background(move || {
                let tunnel = vpn_core::helper::status().unwrap_or(false);
                vpn_core::probe::set_tunnel_up(tunnel);
                if tunnel || vpn_core::browser_proxy::running().vpn.is_some() { "Подключено".into() } else { "Отключено".into() }
            }).await;
        }
        #[cfg(unix)]
        background(move || match vpn_core::helper::status() {
            Ok(true) => {
                vpn_core::probe::set_tunnel_up(true);
                "Подключено".into()
            }
            Ok(false) => {
                vpn_core::probe::set_tunnel_up(false);
                "Отключено".into()
            }
            Err(e) => {
                vpn_core::probe::set_tunnel_up(true);
                format!("Статус недоступен: {e}")
            }
        })
        .await
    }
    pub async fn connect(profile: String) -> String {
        #[cfg(target_os = "android")]
        return android::connect(profile).await;
        #[cfg(not(target_os = "android"))]
        background(move || {
            let result = (|| -> Result<String, String> {
                #[cfg(unix)]
                let _operation = control_state()
                    .operation
                    .lock()
                    .map_err(|_| "Управление VPN недоступно")?;
                let p: serde_json::Value =
                    serde_json::from_str(&profile).map_err(|e| e.to_string())?;
                #[cfg(windows)]
                { return if p["kind"] == "imported" {
                    windows::connect(p["id"].as_str().unwrap_or(""))
                } else { Err("В Windows доступны только импортированные конфигурации".into()) }; }
                #[cfg(unix)]
                if p["kind"] == "imported" {
                    #[cfg(target_os = "macos")]
                    if let Some(port) = proxy_target()? {
                        return vpn_core::browser_proxy::start_vpn(p["id"].as_str().unwrap_or(""), port);
                    }
                    vpn_core::vpn_control::connect_imported_inner(
                        &Default::default(),
                        p["id"].as_str().unwrap_or(""),
                    )
                } else {
                    Err("Импортируйте конфигурацию или подписку".into())
                }
            })();
            result.unwrap_or_else(|e| format!("Ошибка: {e}"))
        })
        .await
    }
    pub async fn disconnect() -> String {
        #[cfg(target_os = "android")]
        return background(android::disconnect).await;
        #[cfg(not(target_os = "android"))]
        background(move || {
            #[cfg(unix)]
            let _operation = match control_state().operation.lock() {
                Ok(lock) => lock,
                Err(_) => return "Ошибка: управление VPN недоступно".into(),
            };
            #[cfg(target_os = "macos")]
            let result = match proxy_target() {
                // Disconnect stops whatever runs: the VPN proxy and the tunnel, if it is still up.
                Ok(Some(_)) => vpn_core::browser_proxy::stop_vpn().and_then(|_| vpn_core::vpn_control::stop_vpn_inner(&Default::default())),
                Ok(None) => vpn_core::vpn_control::stop_vpn_inner(&Default::default()),
                Err(error) => Err(error),
            };
            #[cfg(all(unix, not(target_os = "macos")))]
            let result = vpn_core::vpn_control::stop_vpn_inner(&Default::default());
            #[cfg(windows)]
            let result = windows::disconnect();
            match result {
                Ok(()) => "Отключено".into(),
                Err(e) => format!("Ошибка: {e}"),
            }
        })
        .await
    }
    /// Stop every local service before the app exits: VPN tunnel and helper children, browser proxy, MCP server and probes.
    pub async fn shutdown() -> String {
        background(move || {
            let mut errors: Vec<String> = Vec::new();
            // On Android the VPN service outlives the app's window, as other VPN apps do.
            #[cfg(all(unix, not(target_os = "android")))]
            {
                let _operation = control_state().operation.lock().ok();
                if let Err(error) = vpn_core::vpn_control::shutdown_all(&Default::default()) {
                    errors.push(error);
                }
                if let Err(error) = control::shutdown() {
                    errors.push(format!("MCP: {error}"));
                }
                vpn_core::probe::set_tunnel_up(false);
            }
            #[cfg(windows)]
            {
                if let Err(error) = windows::disconnect() {
                    errors.push(format!("VPN: {error}"));
                }
                if let Err(error) = windows::stop_all_proxies() {
                    errors.push(format!("прокси: {error}"));
                }
            }
            stop_probes();
            if errors.is_empty() { String::new() } else { format!("Ошибка остановки: {}", errors.join("; ")) }
        })
        .await
    }
    /// Import profiles or an HTTPS subscription.
    pub async fn import(text: String) -> String {
        background(move || {
            if text.trim().is_empty() {
                return "Ошибка: буфер пуст".into();
            }
            let result = if let Some(url) = vpn_core::subscription::subscription_url(&text) {
                vpn_core::subscription::add_subscription_group(url).map(|summary| {
                    format!(
                        "Подписка добавлена: {} конфигураций",
                        summary["items"].as_array().map_or(0, Vec::len)
                    )
                })
            } else {
                vpn_core::import_profiles(&text, None)
                    .map(|v| format!("Импортировано конфигураций: {}", v.len()))
            };
            result.unwrap_or_else(|e| format!("Ошибка: {e}"))
        })
        .await
    }
    /// Scan a QR code with the camera (Android): the decoded text, "" when cancelled.
    pub async fn scan_qr() -> String {
        #[cfg(target_os = "android")]
        {
            qr::scan().await
        }
        #[cfg(not(target_os = "android"))]
        {
            "Ошибка: сканирование QR доступно только на Android".into()
        }
    }
    /// Remove a profile from the client list: imported profiles are deleted, server profiles are unpinned and stay on the panel.
    pub async fn delete_profile(profile: String) -> String {
        background(move || {
            let result = (|| -> Result<String, String> {
                let p: serde_json::Value =
                    serde_json::from_str(&profile).map_err(|e| e.to_string())?;
                match p["kind"].as_str() {
                    Some("imported") => {
                        vpn_core::delete_imported_profile(p["id"].as_str().unwrap_or(""))?;
                        Ok("Конфигурация удалена".into())
                    }
                    _ => Err("некорректная конфигурация".into()),
                }
            })();
            result.unwrap_or_else(|e| format!("Ошибка: {e}"))
        })
        .await
    }
    /// List profile groups and whether each is backed by a saved subscription; never exposes URLs or links.
    pub async fn profile_groups() -> String {
        background(move || {
            let result = (|| -> Result<Vec<serde_json::Value>, String> {
                let subscriptions = vpn_core::subscription::list_subscriptions()?;
                let ids: std::collections::HashSet<String> = subscriptions
                    .iter()
                    .filter_map(|s| s["id"].as_str().map(str::to_owned))
                    .collect();
                Ok(vpn_core::groups::list_profile_groups()?
                    .into_iter()
                    .map(|group| {
                        let subscription = ids.contains(&group.id);
                        serde_json::json!({
                            "id": group.id,
                            "name": group.name,
                            "members": group.members,
                            "subscription": subscription,
                        })
                    })
                    .collect())
            })();
            match result {
                Ok(groups) => serde_json::json!({"groups": groups}).to_string(),
                Err(e) => serde_json::json!({"error": e}).to_string(),
            }
        })
        .await
    }
    /// The subscription's routing block (null when it uses the base routing).
    pub async fn subscription_routing(id: String) -> String {
        background(move || match vpn_core::subscription::subscription_routing(&id) {
            Ok(routing) => serde_json::json!({"routing": routing}).to_string(),
            Err(e) => serde_json::json!({"error": e}).to_string(),
        })
        .await
    }
    /// Save or clear (empty text) a subscription's routing block that overrides the base routing.
    pub async fn set_subscription_routing(id: String, routing: String) -> String {
        background(move || {
            let result = (|| -> Result<String, String> {
                let text = routing.trim();
                let block = if text.is_empty() || text == "null" {
                    None
                } else {
                    let parsed: vpn_core::profile::RoutingBlock = serde_json::from_str(text)
                        .map_err(|e| format!("Некорректный JSON: {e}"))?;
                    Some(parsed.validated()?)
                };
                vpn_core::subscription::set_subscription_routing(&id, block)?;
                Ok("Маршрутизация сохранена; применится при следующем подключении".into())
            })();
            result.unwrap_or_else(|e| format!("Ошибка: {e}"))
        })
        .await
    }
    /// Refresh or remove a subscription group with all its configurations.
    pub async fn subscription_action(action: String, id: String) -> String {
        background(move || {
            let result = match action.as_str() {
                "refresh" => {
                    vpn_core::subscription::refresh_subscription_group(&id)
                        .map(|_| "Подписка обновлена")
                }
                "delete" => vpn_core::subscription::delete_subscription_group(&id)
                    .map(|_| "Подписка удалена"),
                _ => Err("Неизвестное действие".into()),
            };
            result
                .map(str::to_owned)
                .unwrap_or_else(|e| format!("Ошибка: {e}"))
        })
        .await
    }
    /// Reorder profile groups; `ids` is a JSON array of group ids.
    pub async fn reorder_groups(ids: String) -> String {
        background(move || {
            let result = (|| -> Result<(), String> {
                let ids: Vec<String> = serde_json::from_str(&ids)
                    .map_err(|_| "Некорректный список групп".to_string())?;
                vpn_core::groups::reorder_profile_groups(&ids)
            })();
            result
                .map(|_| String::new())
                .unwrap_or_else(|e| format!("Ошибка: {e}"))
        })
        .await
    }
    /// Read bypass settings.
    pub async fn settings() -> String {
        background(move || match vpn_core::read_bypass() {
            Ok(bypass) => {
                #[cfg(unix)]
                let log = vpn_core::helper::log_level().ok();
                #[cfg(windows)]
                let log = Some(windows::log_level());
                serde_json::json!({"bypass": bypass, "log": log})
                    .to_string()
            }
            Err(e) => serde_json::json!({"error": e}).to_string(),
        })
        .await
    }
    /// Validate and save bypass settings; changes apply on the next connection.
    pub async fn save_settings(settings: String, log: String) -> String {
        background(move || {
            let result = (|| -> Result<String, String> {
                let bypass: vpn_core::profile::Bypass =
                    serde_json::from_str(&settings).map_err(|e| e.to_string())?;
                vpn_core::write_bypass(bypass.validated()?)?;
                if log == "info" || log == "warning" {
                    #[cfg(unix)]
                    vpn_core::helper::set_log_level(&log)?;
                    #[cfg(windows)]
                    windows::set_log_level(&log)?;
                }
                Ok("Настройки сохранены; применятся при следующем подключении".into())
            })();
            result.unwrap_or_else(|e| format!("Ошибка сохранения: {e}"))
        })
        .await
    }
    /// Read helper counters.
    pub async fn stats() -> String {
        #[cfg(windows)]
        return background(move || windows::stats().map(|v| v.to_string()).unwrap_or_else(|_| "null".into())).await;
        #[cfg(unix)]
        background(move || match vpn_core::helper::stats() {
            Ok(v) => v.to_string(),
            Err(_) => "null".into(),
        })
        .await
    }

}

// A browser cannot inspect or control the host machine's VPN. Keep the same
// module surface so the shared UI can render and explain which actions require
// the installed native client.
#[cfg(target_arch = "wasm32")]
#[module]
impl Vpn {
    /// Browser build version.
    pub fn build_version() -> String {
        let manifest: serde_json::Value = serde_json::from_str(include_str!("../nsh.json")).unwrap_or_default();
        format!("v{} · Web", manifest["version"].as_str().unwrap_or("unknown"))
    }
    /// Reachability probes are unavailable in a browser.
    pub fn start_probes() {}
    /// Reachability probes are unavailable in a browser.
    pub fn probe_now() {}
    /// Return an empty set of probe results.
    pub fn probe_results() -> String { "{}".into() }
    /// VPN exit IP lookup is unavailable in a browser.
    pub async fn exit_ip() -> String { "Недоступно в браузере".into() }
    /// The local control socket is available only in the native client.
    pub async fn start_control() -> String { "MCP доступен только в установленном клиенте".into() }
    /// MCP is unavailable in the browser.
    pub async fn mcp_settings() -> String { "{\"available\":false,\"enabled\":false}".into() }
    /// MCP is unavailable in the browser.
    pub async fn set_mcp_enabled(_enabled: bool) -> String { "MCP доступен только в установленном клиенте".into() }
    pub async fn browser_proxy_status() -> String { "{\"available\":false,\"port\":10809,\"mode\":\"vpn\",\"running\":null}".into() }
    pub async fn set_browser_proxy_settings(_connect: String, _proxy_port: String, _direct_enabled: bool, _direct_port: String) -> String { "Прокси для браузера доступен только в установленном клиенте".into() }
    pub async fn start_browser_proxy() -> String { String::new() }
    /// Profile selection is unavailable in a browser.
    pub fn select_profile(_profile: String) -> String { String::new() }
    /// Return an empty profile list for the browser UI.
    pub async fn profiles() -> String { "{\"profiles\":[]}".into() }
    /// Report the browser build as disconnected.
    pub async fn status() -> String { "Отключено".into() }
    /// VPN connections require the installed native client.
    pub async fn connect(_profile: String) -> String { "Подключение VPN доступно только в установленном клиенте".into() }
    /// VPN connections require the installed native client.
    pub async fn disconnect() -> String { "Управление VPN доступно только в установленном клиенте".into() }
    /// No local services run in the browser.
    pub async fn shutdown() -> String { String::new() }
    /// Profile imports require the installed native client.
    pub async fn import(_text: String) -> String { "Импорт доступен только в установленном клиенте".into() }
    /// QR scanning requires the Android client.
    pub async fn scan_qr() -> String { "Сканирование QR доступно только на Android".into() }
    /// Profile management requires the installed native client.
    pub async fn delete_profile(_profile: String) -> String { "Управление профилями доступно только в установленном клиенте".into() }
    /// Return an empty group list for the browser UI.
    pub async fn profile_groups() -> String { "{\"groups\":[]}".into() }
    /// Subscription routing is unavailable in the browser.
    pub async fn subscription_routing(_id: String) -> String { "{\"error\":\"Маршрутизация подписок доступна только в установленном клиенте\"}".into() }
    /// Subscription routing cannot be saved in the browser.
    pub async fn set_subscription_routing(_id: String, _routing: String) -> String { "Маршрутизация подписок доступна только в установленном клиенте".into() }
    /// Subscription management requires the installed native client.
    pub async fn subscription_action(_action: String, _id: String) -> String { "Управление подписками доступно только в установленном клиенте".into() }
    /// Group reordering requires the installed native client.
    pub async fn reorder_groups(_ids: String) -> String { "Управление группами доступно только в установленном клиенте".into() }
    /// Return empty browser settings.
    pub async fn settings() -> String { "{\"bypass\":{\"entries\":[],\"bittorrent\":false},\"log\":null}".into() }
    /// Settings are stored by the installed native client.
    pub async fn save_settings(_settings: String, _log: String) -> String { "Настройки сохраняются в установленном клиенте".into() }
    /// Traffic counters are unavailable in a browser.
    pub async fn stats() -> String { "null".into() }
}
