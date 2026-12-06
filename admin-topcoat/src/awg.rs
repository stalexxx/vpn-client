//! AmneziaWG + WARP section of the admin console.
//!
//! Mirrors `ui/awg.js` + `src-tauri/src/awg.rs` (thin over
//! `vpn_core::amnezia`), calling `vpn-core` directly — no Tauri IPC.
//!
//! Mount: `mod awg;` — handlers use explicit absolute paths and are collected
//! by the scaffold envelope's `.discover()` next to the `/servers/{id}` pages;
//! the standalone `/awg?server=<id>` page below keeps the crate checkable alone.
//! error strings pass through unchanged. Every `/api/*` route is a POST JSON
//! API whose path mirrors the Tauri `invoke('…')` name 1:1, except the
//! read-only install-log poll (`GET /api/awg_install_log`). POSTs must go
//! through the scaffold's CSRF guard; GETs stay read-only.
//!
//! Differences from the Tauri UI (intentional, no file-manager on the server):
//! `awg_add_client`/`awg_client_config` save the `.conf` next to the admin
//! (like before) but instead of `awg_reveal` the page shows the saved path.

use std::future::Future;
use vpn_core::amnezia::{AwgClient, AwgServer};

use topcoat::{
    asset::{asset, Asset},
    context::Cx,
    router::{content::Json, page, route},
    runtime::shard,
    view::{component, view, View},
    Result,
};

const AWG_CSS: Asset = asset!("../../ui/admin-gpui.css");
// Handlers use explicit absolute paths and are collected by the scaffold
// envelope's `.discover()` — this module only needs its `mod awg;` line.
// ---------------------------------------------------------------------------
// Helpers: blocking calls, JSON envelope, .conf delivery.
// ---------------------------------------------------------------------------

/// Runs blocking `vpn_core` work off the async runtime (mirrors the Tauri
/// `blocking()` helper in `src-tauri/src/awg.rs`).
async fn blocking<F, T>(f: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

fn ok(body: serde_json::Value) -> Json<serde_json::Value> {
    let mut map = serde_json::Map::new();
    map.insert("ok".into(), serde_json::Value::Bool(true));
    if let serde_json::Value::Object(extra) = body {
        map.extend(extra);
    }
    Json(serde_json::Value::Object(map))
}

fn err(message: impl Into<String>) -> Json<serde_json::Value> {
    Json(serde_json::json!({"ok": false, "error": message.into()}))
}

/// Saves the client `.conf` next to the admin and builds the share payload.
/// Port of `deliver()` in `src-tauri/src/awg.rs`; the file-manager reveal is
/// dropped — callers show `path` instead.
fn deliver(server: &AwgServer, client: &str, conf: String) -> Result<serde_json::Value, String> {
    let dir = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or("нет HOME")?
        .join("Downloads");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let safe: String = server
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = dir.join(format!("{safe}-{client}.conf"));
    // Create the file 0600 so the private key is never readable, even briefly.
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    std::io::Write::write_all(
        &mut opts.open(&path).map_err(|e| e.to_string())?,
        conf.as_bytes(),
    )
    .map_err(|e| e.to_string())?;
    vpn_core::compat::restrict_path(&path).map_err(|e| e.to_string())?;
    let link = vpn_core::amnezia::vpn_link(&format!("{} · {}", server.name, client), &conf)?;
    let qr = vpn_core::amnezia::qr_svg(&conf)?;
    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "conf": conf,
        "link": link,
        "qr_svg": qr,
    }))
}

// ---------------------------------------------------------------------------
// Request bodies (field names mirror the Tauri invoke args 1:1).
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct IdReq {
    id: String,
}

#[derive(serde::Deserialize)]
struct InstallReq {
    name: String,
    ssh_target: String,
    ssh_key: Option<String>,
    port: Option<u16>,
    tools: Option<String>,
    country: Option<String>,
}

#[derive(serde::Deserialize)]
struct ClientReq {
    id: String,
    client: String,
}

#[derive(serde::Deserialize)]
struct SetPinnedReq {
    id: String,
    client: String,
    pinned: bool,
}

#[derive(serde::Deserialize)]
struct UninstallReq {
    id: String,
    #[serde(default)]
    confirm: bool,
}

#[derive(serde::Deserialize)]
struct ImportReq {
    text: String,
    name: Option<String>,
}

#[derive(serde::Deserialize)]
struct RenameImportedReq {
    id: String,
    name: String,
}

#[derive(serde::Deserialize)]
struct AwgQuery {
    #[serde(default)]
    server: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    key: Option<String>,
}

// ---------------------------------------------------------------------------
// Pages.
// ---------------------------------------------------------------------------

struct Detail {
    server: AwgServer,
    clients: Vec<AwgClient>,
    status: String,
    pinned: Vec<String>,
}

/// Read-only snapshot for the first paint; mutations re-fetch via the API.
async fn load_detail(id: &str) -> Result<Detail, String> {
    let server = blocking({
        let id = id.to_owned();
        move || vpn_core::amnezia::find_server(&id)
    })
    .await?;
    let clients = blocking({
        let server = server.clone();
        move || vpn_core::amnezia::list_clients(&server)
    })
    .await
    .unwrap_or_default();
    let status = blocking({
        let server = server.clone();
        move || vpn_core::amnezia::status(&server)
    })
    .await
    .unwrap_or_else(|e| format!("Статус недоступен: {e}"));
    let prefix = format!("{}:", server.id);
    let pinned = blocking(move || vpn_core::pinned_awg_sources())
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|s| s.strip_prefix(&prefix).map(str::to_owned))
        .collect();
    Ok(Detail {
        server,
        clients,
        status,
        pinned,
    })
}

/// Standalone section: `/awg` lists servers + import form, `/awg?server=<id>`
/// shows one server (status, install, clients, uninstall). The
/// `/servers/{id}` tab embeds the same data via the JSON API.
#[page("/awg")]
pub async fn awg_page(cx: &Cx) -> Result<impl View + '_> {
    let query: AwgQuery = topcoat::router::parse_query_params(cx).unwrap_or(AwgQuery {
        server: None,
        target: None,
        name: None,
        key: None,
    });
    let prefill_target = query.target.clone().unwrap_or_default();
    let prefill_name = query.name.clone().unwrap_or_default();
    let prefill_key = query.key.clone().unwrap_or_default();
    // Прилёт с кнопки «AmneziaWG + WARP» из обзора (?target=): показываем только
    // форму установки, без простыни всех серверов и импортов.
    let install_focus = !prefill_target.is_empty();
    let servers = blocking(vpn_core::amnezia::list_servers)
        .await
        .unwrap_or_default();
    let selected_id = match &query.server {
        Some(id) if !id.is_empty() => Some(id.clone()),
        _ => None,
    };
    let imported = blocking(vpn_core::list_imported_profiles)
        .await
        .unwrap_or_default();
    let connectable = blocking(vpn_core::list_connectable_profiles)
        .await
        .unwrap_or_default();
    let title = match &selected_id {
        Some(id) => servers
            .iter()
            .find(|s| &s.id == id)
            .map(|s| format!("AmneziaWG · {}", s.name)),
        _ => None,
    }
    .unwrap_or_else(|| "AmneziaWG + WARP".to_string());
    let servers_empty = servers.is_empty();
    let imported_empty = imported.is_empty();
    let connectable_empty = connectable.is_empty();
    // Stylesheet + runtime script are served by the scaffold envelope
    // (existing `ui/admin-gpui.css` via `asset!`, `topcoat::dev::script()` in
    // `<head>`); the standalone shell below only covers `cargo check` alone.
    Ok(view! {
        <!DOCTYPE html>
        <html lang="ru">
            <head>
                <meta charset="utf-8" />
                <meta name="viewport" content="width=device-width, initial-scale=1" />
                <title>(title)</title>
                <link rel="stylesheet" href=(AWG_CSS) />
            </head>
            <body>
                <main class="admin-app">
                    <aside class="sidebar">
                        <div class="side-title"><div><strong>"AmneziaWG + WARP"</strong><small>"VPN-админ"</small></div></div>
                        <nav><a href="/">"← Обзор"</a>" · "<a href="/awg">"Все серверы"</a></nav>
                    </aside>
                    <div class="workspace">
                    <div id="awg-status" class="status" role="status"></div>
                    if selected_id.is_none() {
                        if !install_focus {
                        <section class="tab-panel">
                            <div class="section-head"><div><h2>"Серверы"</h2></div></div>
                            if servers_empty {
                                <p class="empty-state">"Серверов пока нет — установите AmneziaWG через форму ниже."</p>
                            } else {
                                <ul>
                                    for s in &servers {
                                        <li><a href=(format!("/awg?server={}", s.id))>(s.name.clone())" · UDP "(s.port)</a></li>
                                    }
                                </ul>
                            }
                        </section>
                        }
                        <section class="tab-panel">
                            <div class="section-head"><div><h2>"Установить AmneziaWG"</h2><p class="muted">"Трафик клиентов выходит через Cloudflare WARP. Нужен сервер Ubuntu/Debian x86_64."</p></div></div>
                            <div class="settings-form">
                            <label>"Имя" <input id="awg-name" type="text" value=(prefill_name.clone()) /></label>
                            <label>"SSH-цель" <input id="awg-target" type="text" placeholder="root@хост" value=(prefill_target.clone()) /></label>
                            <label>"SSH-ключ" <input id="awg-key" type="text" placeholder="по умолчанию" value=(prefill_key.clone()) /></label>
                            <label>"UDP-порт" <input id="awg-port" type="text" placeholder="случайный" /></label>
                            <label>"Инструменты"
                                <select id="awg-tools">
                                    <option value="github" selected="selected">"github"</option>
                                    <option value="ppa">"ppa"</option>
                                </select>
                            </label>
                            <label>"Страна" <input id="awg-country" type="text" /></label>
                            <button id="awg-install" class="primary" type="button">"Установить (1–3 минуты)"</button>
                            </div>
                            <p id="awg-install-status" class="status" role="status"></p>
                            install_log_view()
                        </section>
                    } else {
                        awg_detail(server_id: selected_id.clone().unwrap_or_default())
                    }
                    if !install_focus {
                    <section class="tab-panel">
                        <div class="section-head"><div><h2>"Импорт конфигураций"</h2></div></div>
                        <div class="settings-form">
                        <label>"Текст конфига или ссылка" <textarea id="import-text" rows="6"></textarea></label>
                        <label>"Имя" <input id="import-name" type="text" /></label>
                        <button id="import-add" class="primary" type="button">"Импортировать"</button>
                        </div>
                        if imported_empty {
                            <p class="empty-state">"Импортированных конфигураций нет."</p>
                        } else {
                            <ul id="imported-list">
                                for p in &imported {
                                    <li>(profile_line(p))</li>
                                }
                            </ul>
                        }
                        if !connectable_empty {
                            <h3>"Доступно для подключения"</h3>
                            <ul>
                                for p in &connectable {
                                    <li>(profile_line(p))</li>
                                }
                            </ul>
                        }
                    </section>
                    }
                    </div>
                </main>
                <script src="/awg/app.js" defer="defer"></script>
            </body>
        </html>
    })
}

fn profile_line(p: &serde_json::Value) -> String {
    let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("?");
    let id = p.get("id").and_then(|v| v.as_str()).unwrap_or("?");
    format!("{name} ({id})")
}

/// Detail section for one server: status, clients, add-client, uninstall.
/// Loads its own snapshot; mutations re-fetch via the JSON API.
#[component]
async fn awg_detail(cx: &Cx, server_id: String) -> Result<impl View + '_> {
    let d = load_detail(&server_id).await.map_err(topcoat::Error::msg)?;
    let clients_empty = d.clients.is_empty();
    let warp_note = warp_handshake(&d.status);
    let server_id = d.server.id.clone();
    let rows: Vec<(String, String, bool)> = d
        .clients
        .iter()
        .map(|c| {
            (
                c.name.clone(),
                c.address.clone(),
                d.pinned.iter().any(|p| p == &c.name),
            )
        })
        .collect();
    Ok(view! {
        <section class="tab-panel">
            <div class="section-head"><div><h2>(d.server.name.clone())" · UDP "(d.server.port)</h2></div><a href="/awg">"← Все серверы"</a></div>
            <pre id="awg-state">(d.status.clone())</pre>
            <p class="muted">(warp_note)</p>
            <h3>"Журнал последней установки"</h3>
            install_log_view()
            <h3>"Клиенты ("(d.clients.len())")"</h3>
            if clients_empty {
                <p class="empty-state">"Нет клиентов в этом inbound-е."</p>
            } else {
                <div id="awg-clients">
                    for (name, address, is_pinned) in &rows {
                        client_row(server_id: server_id.clone(), name: name.clone(), address: address.clone(), is_pinned: *is_pinned)
                    }
                </div>
            }
            <div class="settings-form">
            <label>"Новый клиент" <input id="awg-client-name" type="text" placeholder="латиница, цифры, - и _" /></label>
            <button id="awg-add-client" class="primary" type="button" data-server=(d.server.id.clone())>"Создать клиента"</button>
            </div>
            <div id="client-share" class="share-card" hidden="hidden">
                <h3>"Новый клиент"</h3>
                <div id="client-qr-svg" class="awg-qr"></div>
                <input id="client-link" type="text" readonly="readonly" />
                <p id="client-saved-path" class="muted"></p>
                <button id="copy-link" class="secondary" type="button">"Копировать ссылку"</button>
                <button id="copy-conf" class="secondary" type="button">"Копировать конфиг"</button>
            </div>
            <div class="danger-zone">
                <div><strong>"Удаление"</strong><p class="muted">"Снесёт AmneziaWG с сервера."</p></div>
                <button id="awg-uninstall" type="button" class="danger" data-server=(d.server.id.clone())>"Удалить с сервера"</button>
            </div>
            <p id="server-status" class="status" role="status"></p>
        </section>
    })
}
#[component]
async fn client_row(
    cx: &Cx,
    server_id: String,
    name: String,
    address: String,
    is_pinned: bool,
) -> Result<impl View + '_> {
    Ok(view! {
        <div class="client-row">
            <span class="client-identity" title=(format!("{name} · {address}"))>(name.clone())</span>
            <span class="client-type">"AmneziaWG · WARP · "(address.clone())</span>
            <label class="client-pin">
                if is_pinned {
                    <input type="checkbox" class="awg-pin" data-server=(server_id.clone()) data-client=(name.clone()) checked="checked" />
                } else {
                    <input type="checkbox" class="awg-pin" data-server=(server_id.clone()) data-client=(name.clone()) />
                }
                "На главном экране"
            </label>
            <span class="client-actions">
                <button type="button" class="awg-show" data-server=(server_id.clone()) data-client=(name.clone())>"QR и ссылка"</button>
                <button type="button" class="danger awg-del" data-server=(server_id.clone()) data-client=(name.clone())>"Удалить"</button>
            </span>
        </div>
    })
}

fn warp_handshake(status: &str) -> String {
    match status
        .lines()
        .find_map(|l| l.strip_prefix("latest handshake: "))
    {
        Some(when) => format!("WARP: рукопожатие {when}."),
        None => "WARP: рукопожатия ещё не было — проверьте сервер.".to_string(),
    }
}

/// Live install output, re-rendered while the install runs (the page polls
/// `GET /api/awg_install_log`; lines stay in place afterwards so the result
/// can be read; `awg_install` clears the log at start).
#[shard]
async fn install_log_view(cx: &Cx) -> Result<impl View + use<'_>> {
    let lines = vpn_core::amnezia::install_log();
    let hidden = lines.is_empty();
    let text = lines.join("\n");
    Ok(view! {
        if hidden {
            <pre id="awg-log" hidden="hidden"></pre>
        } else {
            <pre id="awg-log">(text)</pre>
        }
    })
}

// ---------------------------------------------------------------------------
// Browser script (no build step).
// ---------------------------------------------------------------------------

const APP_JS: &str = include_str!("awg_app.js");

#[route(GET "/awg/app.js")]
pub async fn awg_app_js(cx: &Cx) -> Result<topcoat::router::content::Js<&'static str>> {
    let _ = cx;
    Ok(topcoat::router::content::Js(APP_JS))
}

// ---------------------------------------------------------------------------
// JSON API: POST /api/<invoke-name>, mirrors Tauri args 1:1.
// ---------------------------------------------------------------------------

/// Starts the install (long op, minutes); poll the log while it runs.
/// Clears the previous log first, like the Tauri command.
#[route(POST "/api/awg_install")]
pub async fn api_awg_install(
    cx: &Cx,
    Json(req): Json<InstallReq>,
) -> Result<Json<serde_json::Value>> {
    crate::app::guard_host(cx)?;
    let tools = req.tools.unwrap_or_else(|| "github".to_string());
    let out = blocking(move || {
        vpn_core::amnezia::clear_install_log();
        vpn_core::amnezia::install(
            &req.name,
            &req.ssh_target,
            req.ssh_key.as_deref(),
            req.port,
            req.country,
            &tools,
        )
    })
    .await;
    match out {
        Ok(server) => Ok(ok(serde_json::json!({"server": server}))),
        Err(e) => Ok(err(e)),
    }
}

/// Read-only poll of the current (or last) install run.
#[route(GET "/api/awg_install_log")]
pub async fn api_awg_install_log(cx: &Cx) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    let lines = vpn_core::amnezia::install_log();
    Ok(ok(serde_json::json!({"lines": lines})))
}

#[route(POST "/api/awg_status")]
pub async fn api_awg_status(cx: &Cx, Json(req): Json<IdReq>) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    match blocking(move || {
        let server = vpn_core::amnezia::find_server(&req.id)?;
        vpn_core::amnezia::status(&server)
    })
    .await
    {
        Ok(status) => Ok(ok(serde_json::json!({"status": status}))),
        Err(e) => Ok(err(e)),
    }
}

#[route(POST "/api/awg_clients")]
pub async fn api_awg_clients(cx: &Cx, Json(req): Json<IdReq>) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    match blocking(move || {
        let server = vpn_core::amnezia::find_server(&req.id)?;
        vpn_core::amnezia::list_clients(&server)
    })
    .await
    {
        Ok(clients) => Ok(ok(serde_json::json!({"clients": clients}))),
        Err(e) => Ok(err(e)),
    }
}

#[route(POST "/api/awg_add_client")]
pub async fn api_awg_add_client(
    cx: &Cx,
    Json(req): Json<ClientReq>,
) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    match blocking(move || {
        let server = vpn_core::amnezia::find_server(&req.id)?;
        let conf = vpn_core::amnezia::add_client(&server, &req.client)?;
        deliver(&server, &req.client, conf)
    })
    .await
    {
        Ok(payload) => Ok(ok(payload)),
        Err(e) => Ok(err(e)),
    }
}

#[route(POST "/api/awg_client_config")]
pub async fn api_awg_client_config(
    cx: &Cx,
    Json(req): Json<ClientReq>,
) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    match blocking(move || {
        let server = vpn_core::amnezia::find_server(&req.id)?;
        let conf = vpn_core::amnezia::client_config(&server, &req.client)?;
        deliver(&server, &req.client, conf)
    })
    .await
    {
        Ok(payload) => Ok(ok(payload)),
        Err(e) => Ok(err(e)),
    }
}

#[route(POST "/api/awg_delete_client")]
pub async fn api_awg_delete_client(
    cx: &Cx,
    Json(req): Json<ClientReq>,
) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    match blocking(move || {
        let server = vpn_core::amnezia::find_server(&req.id)?;
        vpn_core::amnezia::delete_client(&server, &req.client)?;
        let _ = vpn_core::unpin_awg(&format!("{}:{}", req.id, req.client));
        Ok::<(), String>(())
    })
    .await
    {
        Ok(()) => Ok(ok(serde_json::json!({}))),
        Err(e) => Ok(err(e)),
    }
}

/// Two-step uninstall: first call without `confirm` asks for confirmation,
/// the confirmed call removes the server (and its pins).
#[route(POST "/api/awg_uninstall")]
pub async fn api_awg_uninstall(
    cx: &Cx,
    Json(req): Json<UninstallReq>,
) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    if !req.confirm {
        return Ok(ok(serde_json::json!({"needs_confirm": true})));
    }
    match blocking(move || {
        let server = vpn_core::amnezia::find_server(&req.id)?;
        vpn_core::amnezia::uninstall(&server)?;
        let _ = vpn_core::unpin_awg(&format!("{}:", req.id));
        Ok::<(), String>(())
    })
    .await
    {
        Ok(()) => Ok(ok(serde_json::json!({}))),
        Err(e) => Ok(err(e)),
    }
}

#[route(POST "/api/awg_pinned")]
pub async fn api_awg_pinned(cx: &Cx, Json(req): Json<IdReq>) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    let prefix = format!("{}:", req.id);
    match blocking(vpn_core::pinned_awg_sources).await {
        Ok(sources) => {
            let pinned: Vec<String> = sources
                .into_iter()
                .filter_map(|s| s.strip_prefix(&prefix).map(str::to_owned))
                .collect();
            Ok(ok(serde_json::json!({"pinned": pinned})))
        }
        Err(e) => Ok(err(e)),
    }
}

/// Pinning imports the client's config as a main-window profile; unpinning
/// removes that copy (mirrors `awg_set_pinned` in `src-tauri/src/awg.rs`).
#[route(POST "/api/awg_set_pinned")]
pub async fn api_awg_set_pinned(
    cx: &Cx,
    Json(req): Json<SetPinnedReq>,
) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    match blocking(move || {
        let source = format!("{}:{}", req.id, req.client);
        if !req.pinned {
            return vpn_core::unpin_awg(&source);
        }
        let server = vpn_core::amnezia::find_server(&req.id)?;
        let conf = vpn_core::amnezia::client_config(&server, &req.client)?;
        let name = format!("{} · {}", server.name, req.client);
        vpn_core::pin_awg_client(
            &source,
            &vpn_core::awglink::conf_to_link(&conf, Some(&name))?,
            &name,
        )
    })
    .await
    {
        Ok(()) => Ok(ok(serde_json::json!({}))),
        Err(e) => Ok(err(e)),
    }
}

// ---------------------------------------------------------------------------
// JSON API: imported profiles (thin over vpn_core::*).
// ---------------------------------------------------------------------------

#[route(POST "/api/import_profiles")]
pub async fn api_import_profiles(
    cx: &Cx,
    Json(req): Json<ImportReq>,
) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    match blocking(move || vpn_core::import_profiles(&req.text, req.name.as_deref())).await {
        Ok(imported) => Ok(ok(serde_json::json!({"imported": imported}))),
        Err(e) => Ok(err(e)),
    }
}

#[route(POST "/api/list_imported_profiles")]
pub async fn api_list_imported_profiles(
    cx: &Cx,
    Json(_): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    match blocking(vpn_core::list_imported_profiles).await {
        Ok(profiles) => Ok(ok(serde_json::json!({"profiles": profiles}))),
        Err(e) => Ok(err(e)),
    }
}

#[route(POST "/api/rename_imported_profile")]
pub async fn api_rename_imported_profile(
    cx: &Cx,
    Json(req): Json<RenameImportedReq>,
) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    match blocking(move || vpn_core::rename_imported_profile(&req.id, &req.name)).await {
        Ok(()) => Ok(ok(serde_json::json!({}))),
        Err(e) => Ok(err(e)),
    }
}

#[route(POST "/api/delete_imported_profile")]
pub async fn api_delete_imported_profile(
    cx: &Cx,
    Json(req): Json<IdReq>,
) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    match blocking(move || vpn_core::delete_imported_profile(&req.id)).await {
        Ok(()) => Ok(ok(serde_json::json!({}))),
        Err(e) => Ok(err(e)),
    }
}

#[route(POST "/api/list_connectable_profiles")]
pub async fn api_list_connectable_profiles(
    cx: &Cx,
    Json(_): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>> {
    let _ = cx;
    match blocking(vpn_core::list_connectable_profiles).await {
        Ok(profiles) => Ok(ok(serde_json::json!({"profiles": profiles}))),
        Err(e) => Ok(err(e)),
    }
}
