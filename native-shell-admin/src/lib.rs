use nsh_core::prelude::*;

#[path = "../../admin-topcoat/src/ssh.rs"]
#[cfg(not(target_arch = "wasm32"))]
mod ssh;
#[cfg(not(target_arch = "wasm32"))]
mod panel_install;

#[cfg(not(target_arch = "wasm32"))]
async fn background(work: impl FnOnce() -> Result<serde_json::Value, String> + Send + 'static) -> String {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || { let _ = sender.send(work()); });
    match receiver.await {
        Ok(Ok(value)) => value.to_string(),
        Ok(Err(error)) => serde_json::json!({"error": error}).to_string(),
        Err(error) => serde_json::json!({"error": error.to_string()}).to_string(),
    }
}

#[module]
/// Native API exposed to the standalone admin application.
pub struct Admin;

#[cfg(target_arch = "wasm32")]
fn web_unavailable() -> String {
    serde_json::json!({"error": "Web-админка требует подключённый локальный API admin-topcoat"}).to_string()
}

// The browser cannot access SSH keys, local files, or the VPN core directly.
// Keep the native module's shape so the static UI can be packaged; the local
// admin-topcoat API can replace these responses when the web bridge is wired.
#[cfg(target_arch = "wasm32")]
#[module]
impl Admin {
    pub async fn servers() -> String { web_unavailable() }
    pub async fn save_host(_name: String, _target: String) -> String { web_unavailable() }
    pub async fn add_key(_target: String, _password: String, _key: String) -> String { web_unavailable() }
    pub async fn check_ssh(_target: String, _key: String) -> String { web_unavailable() }
    pub async fn install_awg(_name: String, _target: String, _key: String) -> String { web_unavailable() }
    pub fn install_log() -> String { String::new() }
    pub async fn awg_clients(_id: String) -> String { web_unavailable() }
    pub async fn awg_add_client(_id: String, _name: String) -> String { web_unavailable() }
    pub async fn install_panel(_target: String, _key: String, _password: String, _install_key: bool) -> String { web_unavailable() }
    pub fn panel_progress() -> String { "{\"running\":false}".into() }
    pub async fn save_installed_panel(_name: String, _target: String) -> String { web_unavailable() }
    pub async fn panel_data(_id: String) -> String { web_unavailable() }
    pub async fn panel_add_client(_id: String, _inbound: u64, _email: String) -> String { web_unavailable() }
    pub async fn panel_share_link(_id: String, _inbound: u64, _email: String) -> String { web_unavailable() }
    pub fn inbound_templates() -> String { "[]".into() }
    pub async fn create_inbound(_id: String, _template: String, _remark: String, _port: u32, _server_name: String, _path: String) -> String { web_unavailable() }
    pub async fn awg_client_config(_id: String, _name: String) -> String { web_unavailable() }
    pub async fn awg_status(_id: String) -> String { web_unavailable() }
    pub async fn panel_pin(_id: String, _inbound: u64, _email: String, _pinned: bool) -> String { web_unavailable() }
    pub async fn awg_pin(_id: String, _name: String) -> String { web_unavailable() }
    pub async fn delete_panel_client(_id: String, _email: String) -> String { web_unavailable() }
    pub async fn delete_awg_client(_id: String, _name: String) -> String { web_unavailable() }
    pub async fn ssh_keys() -> String { web_unavailable() }
    pub async fn set_host_key(_id: String, _key: String) -> String { web_unavailable() }
    pub async fn warp_status(_id: String) -> String { web_unavailable() }
    pub async fn set_warp(_id: String, _enabled: bool) -> String { web_unavailable() }
    pub async fn update_host(_id: String, _name: String) -> String { web_unavailable() }
    pub async fn delete_inbound(_id: String, _inbound: u64) -> String { web_unavailable() }
    pub async fn delete_host(_id: String) -> String { web_unavailable() }
    pub async fn uninstall_awg(_id: String) -> String { web_unavailable() }
    pub async fn add_existing_panel(_host_id: String, _url: String, _token: String) -> String { web_unavailable() }
    pub async fn imported_profiles() -> String { web_unavailable() }
    pub async fn import_profiles(_text: String) -> String { web_unavailable() }
    pub async fn rename_profile(_id: String, _name: String) -> String { web_unavailable() }
    pub async fn delete_profile(_id: String) -> String { web_unavailable() }
    pub async fn update_panel(_id: String, _url: String, _token: String) -> String { web_unavailable() }
    pub async fn groups() -> String { web_unavailable() }
    pub async fn create_group(_name: String) -> String { web_unavailable() }
    pub async fn rename_group(_id: String, _name: String) -> String { web_unavailable() }
    pub async fn delete_group(_id: String) -> String { web_unavailable() }
    pub async fn move_profile(_member: String, _group: String) -> String { web_unavailable() }
    pub async fn connectable_profiles() -> String { web_unavailable() }
    pub fn probe_results() -> String { "{}".into() }
    pub fn probe_now() {}
    pub async fn check_ssh_password(_target: String, _password: String, _key: String) -> String { web_unavailable() }
    pub async fn exit_ip() -> String { web_unavailable() }
    pub async fn delete_panel(_id: String) -> String { web_unavailable() }
    pub async fn rename_panel(_id: String, _name: String) -> String { web_unavailable() }
    pub async fn qr_matrix(text: String) -> String {
        match qrcode::QrCode::new(text.as_bytes()) {
            Ok(qr) => serde_json::json!({"size": qr.width(), "dark": qr.to_colors().iter().map(|c| *c == qrcode::Color::Dark).collect::<Vec<_>>() }).to_string(),
            Err(error) => serde_json::json!({"error": error.to_string()}).to_string(),
        }
    }
}

#[native_module("vpnadmin/native")]
fn native(registry: &mut Registry) { registry.module::<Admin>(); }

#[cfg(not(target_arch = "wasm32"))]
#[module]
impl Admin {
    fn probes() -> &'static vpn_core::probe::ProbeHandle {
        static PROBES: std::sync::OnceLock<vpn_core::probe::ProbeHandle> = std::sync::OnceLock::new();
        PROBES.get_or_init(vpn_core::probe::start)
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn servers() -> String {
        background(|| {
            let hosts = vpn_core::hosts::list_hosts()?;
            let panels = vpn_core::list_servers()?;
            let awg = vpn_core::amnezia::list_servers()?;
            let entries: Vec<_> = hosts.iter().map(|host| {
                let hostname = vpn_core::ssh_host(&host.ssh_target);
                let panel = panels.iter().find(|panel| panel.panel.ssh_target.as_deref().is_some_and(|target| vpn_core::ssh_host(target).eq_ignore_ascii_case(hostname)));
                let node = awg.iter().find(|node| vpn_core::ssh_host(&node.ssh_target).eq_ignore_ascii_case(hostname));
                serde_json::json!({"id": host.id, "panel_id": panel.map(|p| &p.id), "awg_id": node.map(|a| &a.id)})
            }).collect();
            Ok(serde_json::json!({"hosts": hosts, "panels": panels, "awg": awg, "entries": entries}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn save_host(name: String, target: String) -> String {
        background(move || Ok(serde_json::to_value(vpn_core::hosts::save_host(None, &name, &target, None, None)?).map_err(|e| e.to_string())?)).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn add_key(target: String, password: String, key: String) -> String {
        background(move || {
            if key.is_empty() && vpn_core::default_ssh_key().is_none() && vpn_core::list_ssh_keys().is_empty() {
                vpn_core::ensure_ssh_key(None)?;
            }
            Ok(serde_json::json!({"message": ssh::add_ssh_key_blocking(&target, &password, (!key.is_empty()).then_some(key.as_str()))?}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn check_ssh(target: String, key: String) -> String {
        background(move || Ok(serde_json::json!({"message": ssh::check_ssh_blocking(&target, None, (!key.is_empty()).then_some(key.as_str()))?}))).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn install_awg(name: String, target: String, key: String) -> String {
        background(move || {
            ssh::check_ssh_blocking(&target, None, (!key.is_empty()).then_some(key.as_str()))?;
            vpn_core::amnezia::clear_install_log();
            let server = vpn_core::amnezia::install(&name, &target, (!key.is_empty()).then_some(key.as_str()), None, None, "github")?;
            Ok(serde_json::json!({"message": format!("AmneziaWG установлен, порт {}", server.port)}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub fn install_log() -> String {
        vpn_core::amnezia::install_log().join("\n")
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn awg_clients(id: String) -> String {
        background(move || {
            let server = vpn_core::amnezia::find_server(&id)?;
            Ok(serde_json::json!({"clients": vpn_core::amnezia::list_clients(&server)?}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn awg_add_client(id: String, name: String) -> String {
        background(move || {
            let server = vpn_core::amnezia::find_server(&id)?;
            let config = vpn_core::amnezia::add_client(&server, &name)?;
            let link = vpn_core::amnezia::vpn_link(&format!("{} · {}", server.name, name), &config)?;
            Ok(serde_json::json!({"message": "Клиент добавлен", "config": config, "link": link}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn install_panel(target: String, key: String, password: String, install_key: bool) -> String {
        background(move || {
            let password = (!password.is_empty()).then_some(password);
            ssh::check_ssh_blocking(&target, password.as_deref(), (!key.is_empty()).then_some(key.as_str()))?;
            panel_install::start(target, (!key.is_empty()).then_some(key), password, install_key)?;
            Ok(serde_json::json!({"message": "Установка запущена"}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub fn panel_progress() -> String {
        match panel_install::progress() {
            Ok(value) => value.to_string(),
            Err(error) => serde_json::json!({"error": error}).to_string(),
        }
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn save_installed_panel(name: String, target: String) -> String {
        background(move || {
            let server = panel_install::save(name, target)?;
            Ok(serde_json::json!({"message": "Панель сохранена", "id": server.id}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn panel_data(id: String) -> String {
        background(move || Ok(serde_json::json!({
            "clients": vpn_core::refresh_client_profiles(&id)?,
            "inbounds": vpn_core::server_inbounds(&id)?
        }))).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn panel_add_client(id: String, inbound: u64, email: String) -> String {
        background(move || {
            vpn_core::create_client(&id, inbound, &email)?;
            Ok(serde_json::json!({"message": "Клиент добавлен"}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn panel_share_link(id: String, inbound: u64, email: String) -> String {
        background(move || Ok(serde_json::json!({"link": vpn_core::cached_client_share_link(&id, inbound, &email)?}))).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub fn inbound_templates() -> String {
        serde_json::to_string(&vpn_core::list_inbound_templates()).unwrap_or_default()
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn create_inbound(id: String, template: String, remark: String, port: u32, server_name: String, path: String) -> String {
        background(move || {
            let params = vpn_core::InboundParams { remark, port, server_name, path };
            vpn_core::create_server_inbound(&id, &template, &params)?;
            Ok(serde_json::json!({"message": "Подключение создано"}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn awg_client_config(id: String, name: String) -> String {
        background(move || {
            let server = vpn_core::amnezia::find_server(&id)?;
            let config = vpn_core::amnezia::client_config(&server, &name)?;
            let link = vpn_core::amnezia::vpn_link(&format!("{} · {}", server.name, name), &config)?;
            Ok(serde_json::json!({"config": config, "link": link}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn awg_status(id: String) -> String {
        background(move || {
            let server = vpn_core::amnezia::find_server(&id)?;
            Ok(serde_json::json!({"message": vpn_core::amnezia::status(&server)?}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn panel_pin(id: String, inbound: u64, email: String, pinned: bool) -> String {
        background(move || {
            vpn_core::set_profile_pinned(&id, inbound, &email, pinned)?;
            Ok(serde_json::json!({"message": if pinned { "Профиль добавлен в клиент" } else { "Профиль убран из клиента" }}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn awg_pin(id: String, name: String) -> String {
        background(move || {
            let server = vpn_core::amnezia::find_server(&id)?;
            let config = vpn_core::amnezia::client_config(&server, &name)?;
            let label = format!("{} · {}", server.name, name);
            let link = vpn_core::awglink::conf_to_link(&config, Some(&label))?;
            vpn_core::pin_awg_client(&format!("{}:{}", id, name), &link, &label)?;
            Ok(serde_json::json!({"message": "Профиль добавлен в клиент"}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn delete_panel_client(id: String, email: String) -> String {
        background(move || {
            vpn_core::delete_client(&id, &email)?;
            Ok(serde_json::json!({"message": "Клиент удалён"}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn delete_awg_client(id: String, name: String) -> String {
        background(move || {
            let server = vpn_core::amnezia::find_server(&id)?;
            vpn_core::amnezia::delete_client(&server, &name)?;
            let _ = vpn_core::unpin_awg(&format!("{}:{}", id, name));
            Ok(serde_json::json!({"message": "Клиент удалён"}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn ssh_keys() -> String {
        background(|| Ok(serde_json::json!({"keys": vpn_core::list_ssh_keys(), "default": vpn_core::get_default_ssh_key()?}))).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn set_host_key(id: String, key: String) -> String {
        background(move || {
            let host = vpn_core::hosts::list_hosts()?.into_iter().find(|host| host.id == id).ok_or("Сервер не найден")?;
            let selected = (!key.is_empty()).then_some(key);
            vpn_core::hosts::save_host(Some(id), &host.name, &host.ssh_target, selected, host.country)?;
            Ok(serde_json::json!({"message": "SSH-ключ сохранён"}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn warp_status(id: String) -> String {
        background(move || Ok(serde_json::json!({"enabled": vpn_core::warp_status_for_server(&id)?}))).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn set_warp(id: String, enabled: bool) -> String {
        background(move || {
            let message = if enabled { vpn_core::enable_warp_for_server(&id)? } else { vpn_core::disable_warp_for_server(&id)? };
            Ok(serde_json::json!({"message": message}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn update_host(id: String, name: String) -> String {
        background(move || {
            let host = vpn_core::hosts::list_hosts()?.into_iter().find(|host| host.id == id).ok_or("Сервер не найден")?;
            vpn_core::hosts::save_host(Some(id), &name, &host.ssh_target, host.ssh_key, host.country)?;
            Ok(serde_json::json!({"message": "Сервер сохранён"}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn delete_inbound(id: String, inbound: u64) -> String {
        background(move || {
            let message = vpn_core::delete_server_inbound(&id, inbound)?;
            Ok(serde_json::json!({"message": message}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn delete_host(id: String) -> String {
        background(move || {
            vpn_core::hosts::delete_host(&id)?;
            Ok(serde_json::json!({"message": "Сервер удалён из приложения"}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn uninstall_awg(id: String) -> String {
        background(move || {
            let server = vpn_core::amnezia::find_server(&id)?;
            vpn_core::amnezia::uninstall(&server)?;
            let _ = vpn_core::unpin_awg(&format!("{}:", id));
            Ok(serde_json::json!({"message": "AmneziaWG удалён"}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn add_existing_panel(host_id: String, url: String, token: String) -> String {
        background(move || {
            let host = vpn_core::hosts::list_hosts()?.into_iter().find(|host| host.id == host_id).ok_or("Сервер не найден")?;
            let panel = vpn_core::Panel { name: host.name, url, ssh_target: Some(host.ssh_target), panel_host: None, ssh_key: host.ssh_key };
            vpn_core::save_server(None, panel, &token, host.country)?;
            Ok(serde_json::json!({"message": "Панель добавлена"}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn imported_profiles() -> String {
        background(|| Ok(serde_json::json!({"profiles": vpn_core::list_imported_profiles()?}))).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn import_profiles(text: String) -> String {
        background(move || {
            let imported = vpn_core::import_profiles(&text, None)?;
            Ok(serde_json::json!({"message": format!("Импортировано: {}", imported.len())}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn rename_profile(id: String, name: String) -> String {
        background(move || {
            vpn_core::rename_imported_profile(&id, &name)?;
            Ok(serde_json::json!({"message": "Профиль переименован"}))
        }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn delete_profile(id: String) -> String {
        background(move || {
            vpn_core::delete_imported_profile(&id)?;
            Ok(serde_json::json!({"message": "Профиль удалён"}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn update_panel(id: String, url: String, token: String) -> String {
        background(move || {
            let server = vpn_core::list_servers()?.into_iter().find(|server| server.id == id).ok_or("Панель не найдена")?;
            let mut panel = server.panel;
            panel.url = url;
            vpn_core::save_server(Some(id), panel, &token, server.country)?;
            Ok(serde_json::json!({"message": "Настройки панели сохранены"}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn groups() -> String {
        background(|| Ok(serde_json::json!({"groups": vpn_core::groups::list_profile_groups()?}))).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn create_group(name: String) -> String {
        background(move || { vpn_core::groups::create_profile_group(&name)?; Ok(serde_json::json!({"message":"Группа создана"})) }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn rename_group(id: String, name: String) -> String {
        background(move || { vpn_core::groups::rename_profile_group(&id, &name)?; Ok(serde_json::json!({"message":"Группа переименована"})) }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn delete_group(id: String) -> String {
        background(move || { vpn_core::groups::delete_profile_group(&id)?; Ok(serde_json::json!({"message":"Группа удалена"})) }).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn move_profile(member: String, group: String) -> String {
        background(move || { vpn_core::groups::move_profile_to_group(&member, (!group.is_empty()).then_some(group.as_str()))?; Ok(serde_json::json!({"message":"Профиль перемещён"})) }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn connectable_profiles() -> String {
        background(|| Ok(serde_json::json!({"profiles": vpn_core::list_connectable_profiles()?}))).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub fn probe_results() -> String {
        serde_json::to_string(&Self::probes().store.snapshot()).unwrap_or_else(|_| "{}".into())
    }
    /// Runs an admin operation and returns its result as JSON.
    pub fn probe_now() {
        Self::probes().probe_now();
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn check_ssh_password(target: String, password: String, key: String) -> String {
        background(move || Ok(serde_json::json!({"message": ssh::check_ssh_blocking(&target, Some(&password), (!key.is_empty()).then_some(key.as_str()))?}))).await
    }
    /// Runs an admin operation and returns its result as JSON.
    pub async fn exit_ip() -> String {
        background(|| Ok(serde_json::json!({"ip": vpn_core::probe::exit_ip()?}))).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn delete_panel(id: String) -> String {
        background(move || {
            vpn_core::delete_server(&id)?;
            Ok(serde_json::json!({"message":"Панель удалена из приложения"}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn rename_panel(id: String, name: String) -> String {
        background(move || {
            let server = vpn_core::list_servers()?.into_iter().find(|server| server.id == id).ok_or("Панель не найдена")?;
            let mut panel = server.panel;
            panel.name = name;
            vpn_core::save_server(Some(id), panel, "", server.country)?;
            Ok(serde_json::json!({"message":"Название панели сохранено"}))
        }).await
    }

    /// Runs an admin operation and returns its result as JSON.
    pub async fn qr_matrix(text: String) -> String {
        match qrcode::QrCode::new(text.as_bytes()) {
            Ok(qr) => serde_json::json!({"size": qr.width(), "dark": qr.to_colors().iter().map(|c| *c == qrcode::Color::Dark).collect::<Vec<_>>() }).to_string(),
            Err(error) => serde_json::json!({"error": error.to_string()}).to_string(),
        }
    }

}
