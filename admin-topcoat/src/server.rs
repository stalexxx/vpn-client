//! Server detail (`/servers/{id}`): clients / inbounds / settings tabs.
//!
//! Mirrors `ui/admin-gpui.js` (tabs, two-step deletes, warp toggle, SSH check)
//! and the `src-tauri/src/mac.rs` server commands + `groups`/`probes`, calling
//! `vpn-core` directly. All blocking/network calls go through
//! `spawn_blocking`; Russian error strings pass through unchanged.
//!
//! Wiring: every handler below uses an explicit path, so `.discover()` picks
//! them up with just `mod server;`. [`routes`] registers the same handlers
//! explicitly for setups without `.discover()` — call exactly one of the two.
//! POST mutations rely on the Scaffold-owned guard (Host validation, CSRF,
//! default OriginPolicy untouched).

use std::collections::HashMap;
use std::future::Future;
use std::sync::LazyLock;

use crate::app::{guard_host, guard_post};
use serde::Deserialize;
use topcoat::{
    context::Cx,
    dev,
    router::{
        content::Json, error::RouterErrorExt, page, parse_query_params, path_param, route,
        RouterBuilder,
    },
    view::{view, Unescaped, View},
    Result,
};

path_param!(id);

static PROBES: LazyLock<vpn_core::probe::ProbeHandle> = LazyLock::new(vpn_core::probe::start);
fn probes() -> &'static vpn_core::probe::ProbeHandle {
    &PROBES
}

// ---------------------------------------------------------------------------
// Small helpers (all take `cx` first only where Topcoat requires it).
// ---------------------------------------------------------------------------

async fn blocking<F, T>(f: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("Фоновая задача прервана: {e}"))?
}

/// Percent-encode for redirect query values.
fn qe(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn ok_data(data: serde_json::Value) -> Json<serde_json::Value> {
    Json(serde_json::json!({"ok": true, "data": data}))
}

fn api_err(e: String) -> Json<serde_json::Value> {
    Json(serde_json::json!({"ok": false, "error": e}))
}

#[derive(Clone, Default)]
struct Client {
    email: String,
    inbound_id: u64,
    inbound_name: String,
    port: u64,
    enabled: bool,
    inbound_enabled: bool,
    protocol: String,
    has_local_config: bool,
    transport: String,
}

fn b(v: &serde_json::Value, k: &str) -> bool {
    v.get(k)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn parse_clients(v: &serde_json::Value) -> Vec<Client> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|p| Client {
                    email: p
                        .get("email")
                        .and_then(|e| e.as_str())
                        .unwrap_or("")
                        .to_owned(),
                    inbound_id: p
                        .get("inbound_id")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0),
                    inbound_name: p
                        .get("inbound_name")
                        .and_then(|e| e.as_str())
                        .unwrap_or("Подключение")
                        .to_owned(),
                    port: p
                        .get("port")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0),
                    enabled: b(p, "enabled"),
                    inbound_enabled: b(p, "inbound_enabled"),
                    protocol: p
                        .get("protocol")
                        .and_then(|e| e.as_str())
                        .unwrap_or("")
                        .to_owned(),
                    has_local_config: b(p, "has_local_config"),
                    transport: p
                        .get("transport")
                        .and_then(|e| e.as_str())
                        .unwrap_or("")
                        .to_owned(),
                })
                .filter(|c| !c.email.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Clone, Default)]
struct Inbound {
    id: u64,
    remark: String,
    protocol: String,
    port: u64,
    enable: bool,
}

fn parse_inbounds(v: &serde_json::Value) -> Vec<Inbound> {
    v.as_array()
        .map(|a| {
            a.iter()
                .map(|i| Inbound {
                    id: i.get("id").and_then(serde_json::Value::as_u64).unwrap_or(0),
                    remark: i
                        .get("remark")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_owned(),
                    protocol: i
                        .get("protocol")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_owned(),
                    port: i
                        .get("port")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0),
                    enable: b(i, "enable"),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Mirror of `usableProfile()` in `admin-gpui.js`.
fn usable(c: &Client) -> bool {
    c.enabled
        && c.inbound_enabled
        && (c.protocol == "vless" || c.protocol == "hysteria")
        && c.has_local_config
}

fn is_pinned(pins: &Option<Vec<vpn_core::PinnedProfile>>, server_id: &str, c: &Client) -> bool {
    match pins {
        None => true,
        Some(list) => list.iter().any(|k| {
            k.server_id == server_id && k.inbound_id == c.inbound_id && k.email == c.email
        }),
    }
}

fn server_host(s: &vpn_core::Server) -> String {
    if let Some(h) = s.panel.panel_host.as_deref().filter(|h| !h.is_empty()) {
        return h.to_owned();
    }
    if let Some(t) = s.panel.ssh_target.as_deref() {
        return vpn_core::ssh_host(t).to_owned();
    }
    vpn_core::panel_hostname(&s.panel.url).unwrap_or_else(|_| "Некорректный адрес".to_owned())
}

fn find_server(id: &str) -> Result<vpn_core::Server, String> {
    vpn_core::list_servers()?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| "Сервер не найден".to_owned())
}

fn qr_svg(link: &str) -> Result<String, String> {
    let code = qrcode::QrCode::new(link.as_bytes()).map_err(|e| e.to_string())?;
    Ok(code.render::<qrcode::render::svg::Color>().build())
}

// ---------------------------------------------------------------------------
// SSH check (mirrors `install.rs::check_ssh`, key + password via ASK_PASS).
// ---------------------------------------------------------------------------

#[cfg(unix)]
struct Askpass(std::path::PathBuf);
#[cfg(unix)]
impl Askpass {
    fn create() -> Result<Self, String> {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let dir = std::env::temp_dir().join(format!(
            "vpnclient-askpass-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir(&dir).map_err(|_| "Не удалось подготовить вход по паролю")?;
        let _ = std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let path = dir.join("askpass.sh");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&path)
            .and_then(|mut f| f.write_all(b"#!/bin/sh\nprintf '%s\\n' \"$VPN_SSH_PASSWORD\"\n"))
            .map_err(|_| "Не удалось подготовить вход по паролю")?;
        Ok(Askpass(path))
    }
}
#[cfg(unix)]
impl Drop for Askpass {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        if let Some(dir) = self.0.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

fn ssh_check_blocking(
    target: &str,
    password: Option<&str>,
    key: Option<&str>,
) -> Result<String, String> {
    use std::process::{Command, Stdio};
    if !target.starts_with("root@") || !vpn_core::valid_ssh_target(target) {
        return Err("Укажите SSH-цель в формате root@хост или root@хост:порт".into());
    }
    let password = password.filter(|p| !p.is_empty());
    if password
        .as_deref()
        .is_some_and(|p| p.is_empty() || p.len() > 256 || p.contains(['\0', '\n', '\r']))
    {
        return Err("Недопустимый SSH-пароль".into());
    }
    let key = key.filter(|k| !k.is_empty());
    if let Some(name) = key.as_ref().filter(|n| **n != vpn_core::SYSTEM_SSH_KEY) {
        vpn_core::resolve_ssh_key(name)?;
    }
    let (dest, port) = vpn_core::split_ssh_target(target);
    let dest = dest.to_owned();
    let mut ssh = Command::new("/usr/bin/ssh");
    ssh.args(["-T", "-o", "ConnectTimeout=10"]);
    if let Some(p) = port {
        ssh.args(["-p", &p.to_string()]);
    }
    #[cfg(unix)]
    let askpass;
    #[cfg(unix)]
    if let Some(pw) = password {
        askpass = Some(Askpass::create()?);
        let ask = askpass.as_ref().unwrap();
        ssh.args([
            "-o",
            "BatchMode=no",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            "PreferredAuthentications=password,keyboard-interactive",
            "-o",
            "NumberOfPasswordPrompts=1",
        ])
        .env("SSH_ASKPASS", &ask.0)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("DISPLAY", "vpnclient:0")
        .env("VPN_SSH_PASSWORD", pw);
    } else {
        askpass = None;
        let _ = askpass;
        vpn_core::apply_ssh_key(&mut ssh, key.as_deref())?;
        ssh.args(["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes"]);
    }
    #[cfg(not(unix))]
    {
        if password.is_some() {
            return Err("Проверка по паролю доступна только на Unix".into());
        }
        vpn_core::apply_ssh_key(&mut ssh, key.as_deref())?;
        ssh.args(["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes"]);
    }
    let output = ssh
        .args(["--", &dest, "printf 'VPNCLIENT_SSH_OK\\n'"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Не удалось запустить SSH: {e}"))?;
    if output.status.success() {
        return Ok("SSH-подключение успешно: вход на сервер выполнен.".to_owned());
    }
    let mut error = String::from_utf8_lossy(&output.stderr).into_owned();
    if let Some(secret) = password {
        error = error.replace(secret, "[скрыто]");
    }
    if error.trim().is_empty() {
        error = format!(
            "SSH завершился с кодом {}",
            output
                .status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "нет".into())
        );
    }
    Err(crate::ssh::auth_hint(error.trim().to_owned()))
}

/// Inline actions for the detail page. Every mutation goes through fetch+JSON
/// with the `X-CSRF-Token` header (a plain `<form method=post>` sends no
/// header and is rejected by `guard_post`). The server id comes from the
/// `<meta name=server-id>` tag, so this script needs no interpolation.
const SERVER_JS: &str = r#"
const SID = document.querySelector('meta[name=server-id]').content;
const csrf = document.querySelector('meta[name=csrf-token]').content;
async function api(path, body) {
  const r = await fetch(path, {method: 'POST', headers: {'Content-Type': 'application/json', 'X-CSRF-Token': csrf}, body: JSON.stringify(body || {})});
  const t = await r.json();
  if (r.status === 403) throw new Error('Доступ запрещён — обновите страницу и повторите.');
  if (!r.ok || !t.ok) throw new Error((t && t.error) || ('HTTP ' + r.status));
  return t.data;
}
function go(tab, notice, error) {
  let u = '/servers/' + SID + '?tab=' + tab;
  if (notice) u += '&notice=' + encodeURIComponent(notice);
  if (error) u += '&error=' + encodeURIComponent(error);
  location.href = u;
}
async function call(path, body, tab, ok) {
  try { const d = await api(path, body); go(tab, ok || (typeof d === 'string' ? d : 'Готово'), null); }
  catch (e) { go(tab, null, String((e && e.message) || e)); }
}
function val(id) { const el = document.getElementById(id); return el ? el.value.trim() : ''; }
function raw(id) { const el = document.getElementById(id); return el ? el.value : ''; }
async function refreshAll() {
  try { await api('/api/refresh_client_profiles', {serverId: SID}); await api('/api/list_inbounds', {serverId: SID}); go('clients', 'Клиенты и inbound-ы обновлены.', null); }
  catch (e) { go('clients', null, String((e && e.message) || e)); }
}
async function createClient() {
  const email = val('client-name');
  const inboundId = Number(val('client-inbound'));
  try { await api('/api/create_client', {serverId: SID, inboundId: inboundId, email: email}); location.href = '/servers/' + SID + '?tab=clients&qr=' + encodeURIComponent(email) + '&qr_inbound=' + inboundId + '&notice=' + encodeURIComponent('Клиент создан.'); }
  catch (e) { go('clients', null, String((e && e.message) || e)); }
}
async function delClient(email) { if (!confirm('Точно удалить клиента ' + email + '?')) return; call('/api/delete_client', {serverId: SID, email: email}, 'clients', 'Клиент удалён.'); }
async function pinClient(inboundId, email, pinned) { call('/api/set_profile_pinned', {serverId: SID, inboundId: Number(inboundId), email: email, pinned: pinned === '1'}, 'clients', 'Избранное обновлено.'); }
async function createInbound() {
  const body = {serverId: SID, templateId: val('in-template'), params: {remark: val('in-remark'), port: Number(val('in-port')), serverName: val('in-sni'), path: val('in-path') || '/'}};
  try { const nid = await api('/api/create_server_inbound', body); go('clients', 'Inbound ' + nid + ' создан.', null); }
  catch (e) { go('inbounds', null, String((e && e.message) || e)); }
}
async function delInbound(inboundId) { if (!confirm('Точно удалить inbound ' + inboundId + '?')) return; call('/api/delete_inbound', {serverId: SID, inboundId: Number(inboundId)}, 'inbounds', 'Inbound удалён.'); }
async function saveSettings() {
  call('/api/save_server', {id: SID, name: val('set-name'), url: val('set-url'), token: raw('set-token'), sshTarget: val('set-ssh') || null, panelHost: val('set-panelhost') || null, country: val('set-country') || null, sshKey: val('set-key') || null}, 'settings', 'Настройки сохранены.');
}
async function quickRename() {
  call('/api/save_server', {id: SID, name: val('quick-name'), url: raw('quick-url'), token: '', sshTarget: raw('quick-sshtarget') || null, panelHost: raw('quick-panelhost') || null, country: val('quick-country') || null, sshKey: raw('quick-sshkey') || null}, 'clients', 'Имя сохранено.');
}
async function deleteServer() { if (!confirm('Точно удалить сервер?')) return; try { await api('/api/delete_server', {serverId: SID}); location.href = '/'; } catch (e) { go('clients', null, String((e && e.message) || e)); } }
async function warpToggle(enable) { if (!confirm(enable === '1' ? 'Точно включить WARP?' : 'Точно отключить WARP?')) return; call(enable === '1' ? '/api/enable_server_warp' : '/api/disable_server_warp', {serverId: SID}, 'settings', 'WARP обновлён.'); }
async function sshCheck() {
  const out = document.getElementById('ssh-result'); out.textContent = 'Подключаемся…';
  try { out.textContent = await api('/api/check_ssh', {target: val('ssh-target'), password: raw('ssh-password') || null, sshKey: val('ssh-key') || null}); }
  catch (e) { out.textContent = String((e && e.message) || e); }
}
async function groupCreate() { call('/api/create_profile_group', {name: val('group-new')}, 'settings', 'Группа создана.'); }
async function groupRename(gid, inputId) { call('/api/rename_profile_group', {id: gid, name: val(inputId)}, 'settings', 'Группа переименована.'); }
async function groupDelete(gid) { if (!confirm('Точно удалить группу?')) return; call('/api/delete_profile_group', {id: gid}, 'settings', 'Группа удалена.'); }
async function groupMove() { call('/api/move_profile_to_group', {member: val('move-member'), group: val('move-group') || null}, 'settings', 'Профиль перемещён.'); }
async function probeNow() { call('/api/probe_now', {}, 'settings', 'Проверка запущена.'); }
"#;

// ---------------------------------------------------------------------------
// Detail page.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct DetailQuery {
    tab: Option<String>,
    qr: Option<String>,
    qr_inbound: Option<String>,
    notice: Option<String>,
    error: Option<String>,
}

#[page("/servers/{id}")]
async fn detail(cx: &Cx) -> Result<impl View + '_> {
    let id = id(cx).to_owned();
    guard_host(cx)?;
    let query =
        parse_query_params::<DetailQuery>(cx).map_err(|e| topcoat::Error::msg(e.to_string()))?;
    let tab = query.tab.clone().unwrap_or_else(|| "clients".to_owned());
    let tab = if ["clients", "inbounds", "settings"].contains(&tab.as_str()) {
        tab
    } else {
        "clients".to_owned()
    };
    let qr_email = query.qr.clone();
    let qr_inbound = query.qr_inbound.clone();
    let notice = query.notice.clone().unwrap_or_default();
    let page_err = query.error.clone().unwrap_or_default();

    let sid = id.clone();
    let server = blocking(move || find_server(&sid))
        .await
        .ok_or_not_found()?;

    let sid = id.clone();
    let profiles = blocking(move || vpn_core::list_client_profiles(&sid))
        .await
        .map(|v| parse_clients(&v))
        .unwrap_or_default();
    let sid = id.clone();
    let cached_err = blocking(move || vpn_core::cached_server_inbounds(&sid))
        .await
        .err();
    let sid = id.clone();
    let inbounds = blocking(move || vpn_core::cached_server_inbounds(&sid))
        .await
        .map(|v| parse_inbounds(&v))
        .unwrap_or_default();
    let pins = blocking(vpn_core::list_pinned_profiles)
        .await
        .ok()
        .flatten();

    let host = server_host(&server);
    let country = server.country.clone().unwrap_or_default();
    let ssh_target = server.panel.ssh_target.clone().unwrap_or_default();
    let server_name = server.panel.name.clone();
    let panel_url = server.panel.url.clone();

    // Settings-tab data only (live calls stay off the cached tabs).
    let warp: Option<Result<bool, String>> = if tab == "settings" {
        let sid = id.clone();
        Some(blocking(move || vpn_core::warp_status_for_server(&sid)).await)
    } else {
        None
    };
    let templates: Vec<(String, String, String, u32, String)> = if tab == "inbounds" {
        vpn_core::list_inbound_templates()
            .into_iter()
            .map(|t| {
                (
                    t.id.to_owned(),
                    t.name.to_owned(),
                    t.remark.to_owned(),
                    t.port,
                    t.path.to_owned(),
                )
            })
            .collect()
    } else {
        Vec::new()
    };
    let groups: Vec<(String, String, usize)> = if tab == "settings" {
        blocking(vpn_core::groups::list_profile_groups)
            .await
            .map(|g| {
                g.into_iter()
                    .map(|x| (x.id, x.name, x.members.len()))
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let probe_rows: Vec<(String, String)> = if tab == "settings" {
        let mut rows: Vec<(String, String)> = probes()
            .store
            .snapshot()
            .into_iter()
            .filter(|(k, _)| k.starts_with(&format!("{id}:")))
            .map(|(k, r)| {
                let text = match (&r.ms, &r.error) {
                    (Some(ms), _) => format!("{ms} мс"),
                    (None, Some(e)) => e.clone(),
                    _ => "нет данных".to_owned(),
                };
                (k, text)
            })
            .collect();
        rows.sort();
        rows
    } else {
        Vec::new()
    };
    let exit_ip: Option<String> = if tab == "settings" {
        blocking(vpn_core::probe::exit_ip).await.ok()
    } else {
        None
    };

    // QR for the just-created (or picked) client, like `showQr()`.
    let qr: Option<(String, String)> = match (qr_email, qr_inbound) {
        (Some(email), Some(inbound)) => {
            let inbound_id = inbound.parse::<u64>().ok();
            match inbound_id {
                Some(iid) => {
                    let sid = id.clone();
                    let email2 = email.clone();
                    let link =
                        blocking(move || vpn_core::cached_client_share_link(&sid, iid, &email2))
                            .await;
                    match link {
                        Ok(l) => qr_svg(&l).ok().map(|svg| (email, svg)),
                        Err(_) => None,
                    }
                }
                None => None,
            }
        }
        _ => None,
    };

    let vless: Vec<Inbound> = inbounds
        .iter()
        .filter(|i| i.enable && i.protocol == "vless")
        .cloned()
        .collect();
    let has_vless = !vless.is_empty();
    let ssh_key = server.panel.ssh_key.clone().unwrap_or_default();
    let panel_host = server.panel.panel_host.clone().unwrap_or_default();
    // Pin state is resolved before render so the view holds no borrows of locals.
    let rows: Vec<(Client, bool)> = profiles
        .into_iter()
        .map(|c| {
            let pinned = is_pinned(&pins, &id, &c);
            (c, pinned)
        })
        .collect();

    Ok(view! {
        <html lang="ru">
            <head>
                <meta charset="utf-8" />
                <meta name="server-id" content=(id.clone()) />
                <meta name="csrf-token" content=(crate::app::csrf_token()) />
                <title>"Сервер " (server_name.clone())</title>
                <link rel="stylesheet" href=(crate::app::ADMIN_CSS) />
                dev::script(status_indicator: true)
                <script>(Unescaped::new_unchecked(SERVER_JS))</script>
            </head>
            <body>
                <main>
                    <p><a href="/">"← Все серверы"</a></p>
                    if !notice.is_empty() {
                        <p class="status"> (notice) </p>
                    }
                    if !page_err.is_empty() {
                        <p class="status error"> (page_err) </p>
                    }
                    <header>
                        <h2>(server_name.clone())</h2>
                        <p>"Узел: " (host.clone()) " · Страна: " (country.clone())</p>
                        <div>
                            <input type="text" id="quick-name" value=(server_name.clone()) />
                            <input type="text" id="quick-country" value=(country.clone()) placeholder="Страна (код)" />
                            <input type="hidden" id="quick-url" value=(panel_url.clone()) />
                            <input type="hidden" id="quick-sshtarget" value=(ssh_target.clone()) />
                            <input type="hidden" id="quick-panelhost" value=(panel_host.clone()) />
                            <input type="hidden" id="quick-sshkey" value=(ssh_key.clone()) />
                            <button type="button" onclick="quickRename()">"Переименовать"</button>
                        </div>
                        <p>
                            <a href=(format!("/servers/{id}?tab=settings#ssh"))>"Проверить SSH"</a>
                        </p>
                        <p><button type="button" class="danger" onclick="deleteServer()">"Удалить сервер"</button></p>
                    </header>
                    if ssh_target.is_empty() {
                        <section class="deploy-box">
                            <p>
                                "У сервера нет SSH-цели: установка панели и ключей недоступна. "
                                "Укажите SSH-цель в настройках ниже или продолжите в мастере."
                            </p>
                            <p><a href="/wizard">"Открыть мастер"</a></p>
                        </section>
                    }
                    <nav class="tabs">
                        <a href=(format!("/servers/{id}?tab=clients")) class=(if tab == "clients" { "tab active" } else { "tab" })>
                            "Клиенты"
                        </a>
                        <a href=(format!("/servers/{id}?tab=inbounds")) class=(if tab == "inbounds" { "tab active" } else { "tab" })>
                            "Inbound-ы"
                        </a>
                        <a href=(format!("/servers/{id}?tab=settings")) class=(if tab == "settings" { "tab active" } else { "tab" })>
                            "Настройки"
                        </a>
                    </nav>
                    if tab == "clients" {
                        <section id="tab-clients" class="tab-panel">
                            <button type="button" onclick="refreshAll()">"Обновить"</button>
                            if let Some(err) = cached_err {
                                <p class="status error">"Не удалось загрузить локальный кэш: " (err)</p>
                            }
                            <div>
                                <select id="client-inbound">
                                    for i in vless {
                                        <option value=(i.id.to_string())>
                                            (i.remark.clone()) " · порт " (i.port)
                                        </option>
                                    }
                                </select>
                                <input type="text" id="client-name" placeholder="Имя клиента" />
                                <button type="button" disabled=(!has_vless) onclick="createClient()">"Добавить клиента"</button>
                            </div>
                            if let Some((email, svg)) = qr {
                                <section>
                                    <h3>"Ссылка клиента " (email)</h3>
                                    (Unescaped::new_unchecked(svg))
                                </section>
                            }
                            for r in rows {
                                <div class="client-row">
                                    <span class="client-identity">(r.0.email.clone())</span>
                                    <span class="client-type">
                                        (if r.0.has_local_config {
                                            if r.0.transport == "tcp" { "VLESS · TCP · Reality" } else { "VLESS · TLS · XHTTP" }.to_owned()
                                        } else {
                                            "Нет локальной конфигурации".to_owned()
                                        })
                                    </span>
                                    if usable(&r.0) {
                                            <button type="button" title="Избранное" onclick=(format!("pinClient('{}','{}','{}')", r.0.inbound_id, r.0.email, if r.1 { "0" } else { "1" }))>
                                                (if r.1 { "★" } else { "☆" })
                                            </button>
                                    }
                                    <a href=(format!("/servers/{id}?tab=clients&qr={}&qr_inbound={}", qe(&r.0.email), r.0.inbound_id))>
                                        "QR"
                                    </a>
                                    <button type="button" class="danger" onclick=(format!("delClient('{}')", r.0.email))>"Удалить"</button>
                                </div>
                            }
                        </section>
                    }
                    if tab == "inbounds" {
                        <section id="tab-inbounds" class="tab-panel">
                            <button type="button" onclick="refreshAll()">"Обновить"</button>
                            <div>
                                <select id="in-template">
                                    for t in templates {
                                        <option value=(t.0.clone())>(t.1.clone())</option>
                                    }
                                </select>
                                <input type="text" id="in-remark" placeholder="Название" />
                                <input type="text" id="in-port" placeholder="Порт" />
                                <input type="text" id="in-sni" placeholder="SNI / домен" />
                                <input type="text" id="in-path" value="/" />
                                <button type="button" onclick="createInbound()">"Создать inbound"</button>
                            </div>
                            for i in inbounds {
                                <div class="inbound-item">
                                    <span class="inbound-port">(i.port)</span>
                                    <span class="inbound-copy">
                                        <strong>(i.remark.clone())</strong>
                                        <span>(i.protocol.clone()) " · ID " (i.id)</span>
                                    </span>
                                    <span class=(if i.enable { "badge" } else { "badge off" })>
                                        (if i.enable { "Включён" } else { "Выключен" })
                                    </span>
                                    <button type="button" class="danger" onclick=(format!("delInbound('{}')", i.id))>"Удалить"</button>
                                </div>
                            }
                        </section>
                    }
                    if tab == "settings" {
                        <section id="tab-settings" class="tab-panel">
                            <div>
                                <input type="text" id="set-name" value=(server_name.clone()) />
                                <input type="text" id="set-url" value=(panel_url.clone()) />
                                <input type="password" id="set-token" placeholder="API-токен (пусто — не менять)" />
                                <input type="text" id="set-ssh" value=(ssh_target.clone()) placeholder="root@хост" />
                                <input type="text" id="set-panelhost" value=(panel_host.clone()) />
                                <input type="text" id="set-country" value=(country.clone()) />
                                <input type="text" id="set-key" value=(ssh_key.clone()) placeholder="SSH-ключ" />
                                <button type="button" onclick="saveSettings()">"Сохранить настройки"</button>
                            </div>
                            <section>
                                <h3>"WARP"</h3>
                                if let Some(w) = warp {
                                    match w {
                                        Ok(on) => {
                                            <p>
                                                (if on {
                                                    "Через Cloudflare WARP: сайты видят адрес Cloudflare, а не сервера."
                                                } else {
                                                    "С адреса сервера: сайты видят IP входа."
                                                })
                                            </p>
                                            <p><button type="button" onclick=(if on { "warpToggle('0')" } else { "warpToggle('1')" })>(if on { "Отключить WARP" } else { "Включить WARP" })</button></p>
                                        }
                                        Err(e) => {
                                            <p class="status error">"Не удалось определить: " (e)</p>
                                        }
                                    }
                                }
                            </section>
                            <section id="ssh">
                                <h3>"Проверка SSH"</h3>
                                <div>
                                    <input type="text" id="ssh-target" value=(ssh_target.clone()) />
                                    <input type="password" id="ssh-password" placeholder="Пароль (пусто — по ключу)" />
                                    <input type="hidden" id="ssh-key" value=(ssh_key.clone()) />
                                    <button type="button" onclick="sshCheck()">"Проверить"</button>
                                </div>
                                <p id="ssh-result" class="status"></p>
                            </section>
                            <section>
                                <h3>"Группы профилей"</h3>
                                <div>
                                    <input type="text" id="group-new" placeholder="Новая группа" />
                                    <button type="button" onclick="groupCreate()">"Создать"</button>
                                </div>
                                for g in groups {
                                    <div class="group-row">
                                        <span>(g.1.clone()) " · " (g.2) " профилей"</span>
                                        <input type="text" id=(format!("group-name-{}", g.0)) value=(g.1.clone()) />
                                        <button type="button" onclick=(format!("groupRename('{}','group-name-{}')", g.0, g.0))>"Переименовать"</button>
                                        <button type="button" class="danger" onclick=(format!("groupDelete('{}')", g.0))>"Удалить"</button>
                                    </div>
                                }
                                <div>
                                    <input type="text" id="move-member" placeholder="Ключ профиля (server:inbound:email)" />
                                    <input type="text" id="move-group" placeholder="ID группы (пусто — без группы)" />
                                    <button type="button" onclick="groupMove()">"Переместить"</button>
                                </div>
                            </section>
                            <section>
                                <h3>"Пробы"</h3>
                                <button type="button" onclick="probeNow()">"Проверить сейчас"</button>
                                if let Some(ip) = exit_ip {
                                    <p>"Внешний IP: " (ip)</p>
                                }
                                for pr in probe_rows {
                                    <p><span>(pr.0.clone())</span> " — " <span>(pr.1.clone())</span></p>
                                }
                            </section>
                        </section>
                    }
                </main>
            </body>
        </html>
    })
}

// ---------------------------------------------------------------------------
// JSON API mirroring the Tauri `invoke('…')` names 1:1.
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerRef {
    server_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientRef {
    server_id: String,
    inbound_id: u64,
    email: String,
}

#[route(POST "/api/list_client_profiles")]
async fn api_list_client_profiles(
    cx: &Cx,
    Json(input): Json<ServerRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::list_client_profiles(&input.server_id)).await {
        Ok(v) => Ok(ok_data(v)),
        Err(e) => Ok(api_err(e)),
    }
}

#[route(POST "/api/refresh_client_profiles")]
async fn api_refresh_client_profiles(
    cx: &Cx,
    Json(input): Json<ServerRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::refresh_client_profiles(&input.server_id)).await {
        Ok(v) => Ok(ok_data(v)),
        Err(e) => Ok(api_err(e)),
    }
}

#[route(POST "/api/cached_server_inbounds")]
async fn api_cached_server_inbounds(
    cx: &Cx,
    Json(input): Json<ServerRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::cached_server_inbounds(&input.server_id)).await {
        Ok(v) => Ok(ok_data(v)),
        Err(e) => Ok(api_err(e)),
    }
}

#[route(POST "/api/list_inbounds")]
async fn api_list_inbounds(
    cx: &Cx,
    Json(input): Json<ServerRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::server_inbounds(&input.server_id)).await {
        Ok(v) => Ok(ok_data(v)),
        Err(e) => Ok(api_err(e)),
    }
}

#[route(POST "/api/create_client")]
async fn api_create_client(
    cx: &Cx,
    Json(input): Json<ClientRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || {
        vpn_core::create_client(&input.server_id, input.inbound_id, &input.email)?;
        Ok(format!("Клиент {} создан.", input.email))
    })
    .await
    {
        Ok(m) => Ok(ok_data(serde_json::Value::String(m))),
        Err(e) => Ok(api_err(e)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteClientRef {
    server_id: String,
    email: String,
}

#[route(POST "/api/delete_client")]
async fn api_delete_client(
    cx: &Cx,
    Json(input): Json<DeleteClientRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || {
        vpn_core::delete_client(&input.server_id, &input.email)?;
        Ok("Клиент удалён.".to_owned())
    })
    .await
    {
        Ok(m) => Ok(ok_data(serde_json::Value::String(m))),
        Err(e) => Ok(api_err(e)),
    }
}

#[route(POST "/api/client_qr")]
async fn api_client_qr(cx: &Cx, Json(input): Json<ClientRef>) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || {
        let link =
            vpn_core::cached_client_share_link(&input.server_id, input.inbound_id, &input.email)?;
        let code = qrcode::QrCode::new(link.as_bytes()).map_err(|e| e.to_string())?;
        let size = code.width();
        let pixels: Vec<bool> = code
            .to_colors()
            .iter()
            .map(|c| *c == qrcode::Color::Dark)
            .collect();
        Ok(serde_json::json!({"link": link, "size": size, "pixels": pixels}))
    })
    .await
    {
        Ok(v) => Ok(ok_data(v)),
        Err(e) => Ok(api_err(e)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateInboundRef {
    server_id: String,
    template_id: String,
    params: vpn_core::InboundParams,
}

#[route(POST "/api/create_server_inbound")]
async fn api_create_server_inbound(
    cx: &Cx,
    Json(input): Json<CreateInboundRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || {
        vpn_core::create_server_inbound(&input.server_id, &input.template_id, &input.params)
    })
    .await
    {
        Ok(id) => Ok(ok_data(serde_json::json!(id))),
        Err(e) => Ok(api_err(e)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteInboundRef {
    server_id: String,
    inbound_id: u64,
}

#[route(POST "/api/delete_inbound")]
async fn api_delete_inbound(
    cx: &Cx,
    Json(input): Json<DeleteInboundRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::delete_server_inbound(&input.server_id, input.inbound_id))
        .await
    {
        Ok(m) => Ok(ok_data(serde_json::Value::String(m))),
        Err(e) => Ok(api_err(e)),
    }
}

#[route(POST "/api/list_inbound_templates")]
async fn api_list_inbound_templates(cx: &Cx) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    Ok(ok_data(
        serde_json::to_value(vpn_core::list_inbound_templates()).unwrap_or_default(),
    ))
}

#[route(POST "/api/server_warp_status")]
async fn api_server_warp_status(
    cx: &Cx,
    Json(input): Json<ServerRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::warp_status_for_server(&input.server_id)).await {
        Ok(on) => Ok(ok_data(serde_json::json!(on))),
        Err(e) => Ok(api_err(e)),
    }
}

#[route(POST "/api/enable_server_warp")]
async fn api_enable_server_warp(
    cx: &Cx,
    Json(input): Json<ServerRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::enable_warp_for_server(&input.server_id)).await {
        Ok(m) => Ok(ok_data(serde_json::Value::String(m))),
        Err(e) => Ok(api_err(e)),
    }
}

/// Pushes a client profile straight into the running VPN app over its MCP
/// control socket (`connect` action): the admin never touches tunnel state,
/// the client resolves the profile from the shared local cache and dials.
#[route(POST "/api/push_client")]
async fn api_push_client(cx: &Cx, Json(input): Json<ClientRef>) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || {
        // The client only dials favourites: pushing a profile marks it as
        // chosen first, so it stays visible (starred) in the VPN app.
        vpn_core::set_profile_pinned(&input.server_id, input.inbound_id, &input.email, true)?;
        let path = std::env::var_os("VPN_CLIENT_DEV_SOCKET")
            .or_else(|| std::env::var_os("VPN_CLIENT_TEST_SOCKET"))
            .map(std::path::PathBuf::from)
            .unwrap_or(vpn_core::mcp_control_socket_path()?);
        let mut stream = std::os::unix::net::UnixStream::connect(&path)
            .map_err(|_| "Приложение VPN недоступно. Запустите его.".to_owned())?;
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(120)))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(std::time::Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        let request = serde_json::json!({"action": "connect", "profile": {"server_id": input.server_id, "inbound_id": input.inbound_id, "email": input.email}});
        std::io::Write::write_fmt(&mut stream, format_args!("{request}\n"))
            .map_err(|_| "Не удалось отправить команду приложению".to_owned())?;
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(&stream), &mut line)
            .map_err(|_| "Не удалось получить ответ приложения".to_owned())?;
        let response: serde_json::Value =
            serde_json::from_str(&line).map_err(|_| "Некорректный ответ приложения".to_owned())?;
        let message = response
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Нет ответа от приложения")
            .to_owned();
        if response.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            Ok(serde_json::Value::String(message))
        } else {
            Err(message)
        }
    })
    .await
    {
        Ok(m) => Ok(ok_data(m)),
        Err(e) => Ok(api_err(e)),
    }
}

#[route(POST "/api/disable_server_warp")]
async fn api_disable_server_warp(
    cx: &Cx,
    Json(input): Json<ServerRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::disable_warp_for_server(&input.server_id)).await {
        Ok(m) => Ok(ok_data(serde_json::Value::String(m))),
        Err(e) => Ok(api_err(e)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckSshRef {
    target: String,
    password: Option<String>,
    ssh_key: Option<String>,
}

#[route(POST "/api/check_ssh")]
async fn api_check_ssh(cx: &Cx, Json(input): Json<CheckSshRef>) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || {
        ssh_check_blocking(
            &input.target,
            input.password.filter(|p| !p.is_empty()).as_deref(),
            input.ssh_key.filter(|k| !k.is_empty()).as_deref(),
        )
    })
    .await
    {
        Ok(m) => Ok(ok_data(serde_json::Value::String(m))),
        Err(e) => Ok(api_err(e)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveServerRef {
    id: Option<String>,
    name: String,
    url: String,
    token: String,
    ssh_target: Option<String>,
    panel_host: Option<String>,
    country: Option<String>,
    ssh_key: Option<String>,
}

#[route(POST "/api/save_server")]
async fn api_save_server(
    cx: &Cx,
    Json(input): Json<SaveServerRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || {
        let ssh_key = input.ssh_key.filter(|k| !k.is_empty());
        if let Some(name) = &ssh_key {
            let unchanged = input
                .id
                .as_deref()
                .and_then(|i| {
                    vpn_core::list_servers()
                        .ok()?
                        .into_iter()
                        .find(|s| s.id == i)
                })
                .and_then(|s| s.panel.ssh_key)
                .as_deref()
                == Some(name.as_str());
            if !unchanged && name != vpn_core::SYSTEM_SSH_KEY {
                vpn_core::resolve_ssh_key(name)?;
            }
        }
        vpn_core::save_server(
            input.id,
            vpn_core::Panel {
                name: input.name,
                url: input.url,
                ssh_target: input.ssh_target,
                panel_host: input.panel_host,
                ssh_key,
            },
            &input.token,
            input.country,
        )
    })
    .await
    {
        Ok(s) => Ok(ok_data(serde_json::to_value(s).unwrap_or_default())),
        Err(e) => Ok(api_err(e)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteServerRef {
    server_id: String,
}

#[route(POST "/api/delete_server")]
async fn api_delete_server(
    cx: &Cx,
    Json(input): Json<DeleteServerRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::delete_server(&input.server_id)).await {
        Ok(()) => Ok(ok_data(serde_json::Value::Null)),
        Err(e) => Ok(api_err(e)),
    }
}

#[route(POST "/api/list_pinned_profiles")]
async fn api_list_pinned_profiles(cx: &Cx) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(vpn_core::list_pinned_profiles).await {
        Ok(p) => Ok(ok_data(serde_json::to_value(p).unwrap_or_default())),
        Err(e) => Ok(api_err(e)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PinRef {
    server_id: String,
    inbound_id: u64,
    email: String,
    pinned: bool,
}

#[route(POST "/api/set_profile_pinned")]
async fn api_set_profile_pinned(
    cx: &Cx,
    Json(input): Json<PinRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || {
        vpn_core::set_profile_pinned(
            &input.server_id,
            input.inbound_id,
            &input.email,
            input.pinned,
        )
    })
    .await
    {
        Ok(()) => Ok(ok_data(serde_json::Value::Null)),
        Err(e) => Ok(api_err(e)),
    }
}

#[route(POST "/api/list_profile_groups")]
async fn api_list_profile_groups(cx: &Cx) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(vpn_core::groups::list_profile_groups).await {
        Ok(g) => Ok(ok_data(serde_json::to_value(g).unwrap_or_default())),
        Err(e) => Ok(api_err(e)),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GroupNameRef {
    name: String,
}

#[route(POST "/api/create_profile_group")]
async fn api_create_profile_group(
    cx: &Cx,
    Json(input): Json<GroupNameRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::groups::create_profile_group(&input.name)).await {
        Ok(g) => Ok(ok_data(serde_json::to_value(g).unwrap_or_default())),
        Err(e) => Ok(api_err(e)),
    }
}

#[derive(Deserialize)]
struct RenameGroupRef {
    id: String,
    name: String,
}

#[route(POST "/api/rename_profile_group")]
async fn api_rename_profile_group(
    cx: &Cx,
    Json(input): Json<RenameGroupRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::groups::rename_profile_group(&input.id, &input.name)).await {
        Ok(()) => Ok(ok_data(serde_json::Value::Null)),
        Err(e) => Ok(api_err(e)),
    }
}

#[derive(Deserialize)]
struct DeleteGroupRef {
    id: String,
}

#[route(POST "/api/delete_profile_group")]
async fn api_delete_profile_group(
    cx: &Cx,
    Json(input): Json<DeleteGroupRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || vpn_core::groups::delete_profile_group(&input.id)).await {
        Ok(()) => Ok(ok_data(serde_json::Value::Null)),
        Err(e) => Ok(api_err(e)),
    }
}

#[derive(Deserialize)]
struct MoveGroupRef {
    member: String,
    group: Option<String>,
}

#[route(POST "/api/move_profile_to_group")]
async fn api_move_profile_to_group(
    cx: &Cx,
    Json(input): Json<MoveGroupRef>,
) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(move || {
        vpn_core::groups::move_profile_to_group(&input.member, input.group.as_deref())
    })
    .await
    {
        Ok(()) => Ok(ok_data(serde_json::Value::Null)),
        Err(e) => Ok(api_err(e)),
    }
}

#[route(POST "/api/get_probe_results")]
async fn api_get_probe_results(cx: &Cx) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    Ok(ok_data(
        serde_json::to_value(
            probes()
                .store
                .snapshot()
                .into_iter()
                .collect::<HashMap<_, _>>(),
        )
        .unwrap_or_default(),
    ))
}

#[route(POST "/api/probe_now")]
async fn api_probe_now(cx: &Cx) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    probes().probe_now();
    Ok(ok_data(serde_json::Value::Null))
}

#[route(POST "/api/get_exit_ip")]
async fn api_get_exit_ip(cx: &Cx) -> Result<Json<serde_json::Value>> {
    guard_post(cx)?;
    match blocking(vpn_core::probe::exit_ip).await {
        Ok(ip) => Ok(ok_data(serde_json::Value::String(ip))),
        Err(e) => Ok(api_err(e)),
    }
}

/// Explicit registration for setups without `.discover()` (Scaffold's `main`
/// calls this instead). Do NOT call this when `.discover()` is used — the
/// handlers would register twice.
pub fn routes(builder: RouterBuilder) -> RouterBuilder {
    builder
        .page(detail)
        .route(api_list_client_profiles)
        .route(api_refresh_client_profiles)
        .route(api_cached_server_inbounds)
        .route(api_list_inbounds)
        .route(api_create_client)
        .route(api_delete_client)
        .route(api_client_qr)
        .route(api_create_server_inbound)
        .route(api_delete_inbound)
        .route(api_list_inbound_templates)
        .route(api_server_warp_status)
        .route(api_enable_server_warp)
        .route(api_disable_server_warp)
        .route(api_check_ssh)
        .route(api_save_server)
        .route(api_delete_server)
        .route(api_list_pinned_profiles)
        .route(api_set_profile_pinned)
        .route(api_list_profile_groups)
        .route(api_create_profile_group)
        .route(api_rename_profile_group)
        .route(api_delete_profile_group)
        .route(api_move_profile_to_group)
        .route(api_get_probe_results)
        .route(api_probe_now)
        .route(api_get_exit_ip)
}
