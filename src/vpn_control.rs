use crate::xray::XrayState;

pub fn connect_imported_inner(state: &XrayState, id: &str) -> Result<String, String> {
    prepare_tun(state)?.map_or_else(|| {
        let (link, relay, routing) = tunnel_inputs(id)?;
        let result = crate::helper::start_with_routing(&link, relay.as_deref(), routing.as_ref())?;
        Ok(result)
    }, Ok)
}

/// The share link, relay link and subscription routing that a profile is connected with (TUN and browser proxy alike).
pub fn tunnel_inputs(id: &str) -> Result<(String, Option<String>, Option<crate::profile::RoutingBlock>), String> {
    let link = crate::imported_share_link(id)?;
    let relay = if link.starts_with(crate::awglink::SCHEME) {
        None
    } else if link.starts_with("hysteria2://") {
        Some(crate::imported_relay_link(id)?.ok_or("Для Hysteria 2 в этой сети нужен доступный VLESS/XHTTP relay: добавьте клиента VLESS/XHTTP на сервере или импортируйте vless-ссылку")?)
    } else if crate::profile::vless_config(&link, 10808)?["outbounds"][0]["streamSettings"]["security"] == "reality" {
        crate::reality_relay_link()?
    } else { None };
    let routing = crate::subscription::routing_for_profile(id)?;
    Ok((link, relay, routing))
}

/// Returns `Some(message)` when TUN is already up, otherwise clears legacy proxy state.
fn prepare_tun(state: &XrayState) -> Result<Option<String>, String> {
    // Already connected: the helper switches profiles in place, no legacy cleanup needed.
    if crate::helper::status().unwrap_or(false) {
        return Ok(None);
    }
    // The VPN proxy cannot run next to the tunnel; the direct proxy has its own record and stays.
    #[cfg(target_os = "macos")]
    crate::browser_proxy::stop_vpn()?;
    if crate::xray::has_running_process() && !crate::xray::is_tun_process() {
        crate::xray::stop(state)?;
    }
    let proxy_journal = journal_path()?;
    if proxy_journal.exists() {
        crate::proxy::restore_proxy(&crate::proxy::MacNetworkSetup, &proxy_journal)?;
    }
    Ok(None)
}

/// Stop every local service before the app exits: browser proxy, VPN tunnel (including the helper's Xray and
/// AmneziaWG children and DNS restoration) and any stale direct Xray process. Best effort: all steps run even if
/// one fails, and all errors are reported together.
pub fn shutdown_all(state: &XrayState) -> Result<(), String> {
    let mut errors = Vec::new();
    #[cfg(target_os = "macos")]
    if let Err(error) = crate::browser_proxy::stop_all() {
        errors.push(format!("прокси: {error}"));
    }
    if let Err(error) = stop_vpn_inner(state) {
        errors.push(format!("VPN: {error}"));
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

pub fn stop_vpn_inner(state: &XrayState) -> Result<(), String> {
    if crate::helper::status().is_ok() {
        crate::helper::stop()?;
    }
    let path = journal_path()?;
    if path.exists() {
        crate::proxy::restore_proxy(&crate::proxy::MacNetworkSetup, &path)?;
    }
    if crate::xray::has_running_process() {
        crate::xray::stop(state)?;
    }
    Ok(())
}

pub fn journal_path() -> Result<std::path::PathBuf, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is unavailable")?;
    Ok(std::path::PathBuf::from(home)
        .join("Library/Application Support/VpnClient/proxy-journal.json"))
}
