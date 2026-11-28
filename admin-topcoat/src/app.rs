//! Admin console route root (`crate::app`).
//!
//! Layout reuses `ui/admin-gpui.css` via `asset!` (same look, no redesign);
//! `<head>` includes `topcoat::dev::script()`; the router is
//! `module_router!().discover().assets(AssetBundle::load()?).layer(RuntimeLayer::new()).build()`
//! served with `topcoat::start` (default 127.0.0.1:3000, HOST/PORT override).
//!
//! # Slice hooks (other slices: only add your listed items, never edit bodies here)
//!
//! Every slice module declares its handlers with explicit absolute paths
//! (`#[page("/wizard")]`, `#[route(POST "/api/...")]`); `.discover()` in
//! [`router`] collects them automatically — a slice only adds its `mod` line
//! to `main.rs`. One path = one handler: Topcoat panics on duplicates, so
//! the panel-record endpoints (`/api/save_server`, `/api/delete_server`)
//! and `/api/check_ssh` live ONLY in the `server` slice with the original
//! Tauri shapes, and this module does not re-register them.
//! - `wizard` slice: `src/wizard.rs` — `/wizard` page + `wizard_flow`
//!   component. Route every POST through [`guard_post`] (Host + CSRF check,
//!   403 otherwise) and every blocking `vpn-core` call through [`blocking`].
//! - `server` slice: `src/server.rs` — `/servers/{id}` detail page with
//!   clients/inbounds/settings tabs; owns the panel-record endpoints.
//!   Every POST must go through [`guard_post`], every GET through
//!   [`guard_host`]. Replace the [`server_detail`] placeholder body, keep
//!   its props.
//! - `awg` slice: `src/awg.rs` — AmneziaWG section plus `POST /api/awg_*`
//!   mutations, all guarded by [`guard_post`].
//! - Shared names: [`guard_host`] (GET `/api/*`), [`guard_post`] (every
//!   `POST /api/*`), [`blocking`], [`csrf_token`], [`api_routes`],
//!   [`base_router`], [`router`].
//!
//! Security: Topcoat's default `OriginPolicy` is kept (never
//! `dangerous_disable`/`trust_origins`); localhost alone does not stop
//! CSRF/DNS-rebinding, so POSTs additionally require the per-process CSRF
//! token (cookie + `X-CSRF-Token` header, see [`csrf_token`]) and requests
//! require a loopback `Host` (see [`guard_host`]). Binding refuses
//! non-loopback HOST without `--allow-remote` (see [`enforce_loopback_bind`]).

// `Future` is referenced by `#[page]`/`#[component]` expansions (pre-2024 edition needs the import here).
use std::future::Future;
use std::sync::{LazyLock, OnceLock};

use serde::{Deserialize, Serialize};
use topcoat::{
    Result,
    asset::{Asset, AssetBundle, RouterBuilderAssetExt, asset},
    context::Cx,
    dev,
    router::{
        Router, RouterBuilder, RouterBuilderDiscoverExt, content::Json, error::forbidden,
        header, module_router, page, parse_query_params, request::headers, response::response_headers, route,
    },
    runtime::RuntimeLayer,
    view::{Unescaped, View, component, view},
};

// Reuse the Tauri admin look verbatim (path is relative to this file).
pub(crate) const ADMIN_CSS: Asset = asset!("../../ui/admin-gpui.css");

// ---------------------------------------------------------------------------
// Security envelope
// ---------------------------------------------------------------------------

/// CSRF token issued for this process (single-user local admin): set as a
/// `SameSite=Strict` cookie by the `/` page, required back as the
/// `X-CSRF-Token` header on every `POST /api/*`.
static CSRF_TOKEN: LazyLock<String> = LazyLock::new(|| {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).expect("CSRF token randomness");
    let mut s = String::with_capacity(64);
    for b in buf {
        s.push(char::from_digit((b >> 4) as u32, 16).unwrap());
        s.push(char::from_digit((b & 15) as u32, 16).unwrap());
    }
    s
});

pub fn csrf_token() -> &'static str {
    &CSRF_TOKEN
}

/// Expected Host when bound with `--allow-remote` to a concrete name
/// (loopback hosts are always accepted, anything else is rejected).
static EXPECTED_HOST: OnceLock<String> = OnceLock::new();

/// Refuses a non-loopback HOST unless `--allow-remote` is passed.
/// Called once from `main` before binding.
pub fn enforce_loopback_bind() -> std::result::Result<(), String> {
    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_owned());
    let allow_remote = std::env::args().any(|a| a == "--allow-remote");
    let bare = bare_host(&host).to_lowercase();
    let loopback = bare == "localhost"
        || bare
            .parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false);
    if !loopback && !allow_remote {
        return Err(format!(
            "HOST={host} is not loopback; refusing to bind without --allow-remote"
        ));
    }
    let _ = EXPECTED_HOST.set(bare);
    Ok(())
}

fn bare_host(host: &str) -> &str {
    let host = host.trim();
    if let Some(rest) = host.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            return &rest[..end];
        }
        return host;
    }
    // A bare IPv6 literal (`::1`) holds several colons and no port; only a
    // single colon can separate a `host:port` pair here (bracketed IPv6 with
    // a port is handled above).
    if host.bytes().filter(|&b| b == b':').count() > 1 {
        return host;
    }
    match host.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    }
}

fn host_ok(host: &str) -> bool {
    let bare = bare_host(host).to_lowercase();
    if ["localhost", "127.0.0.1", "::1"].contains(&bare.as_str()) {
        return true;
    }
    if bare
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
    {
        return true;
    }
    EXPECTED_HOST
        .get()
        .is_some_and(|exp| !exp.is_empty() && bare == *exp)
}

fn csrf_ok(headers: &header::HeaderMap) -> bool {
    headers
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|got| {
            let exp = csrf_token();
            got.len() == exp.len() && got == exp
        })
}

/// Rejects requests whose `Host` is not loopback/expected (DNS-rebinding
/// shield). Use for read-only `GET /api/*`; mutations need [`guard_post`].
pub fn guard_host(cx: &Cx) -> Result<()> {
    let ok = headers(cx)
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(host_ok);
    if ok {
        Ok(())
    } else {
        Err(forbidden().into())
    }
}

/// Host check plus per-session CSRF token match. Every `POST /api/*` in this
/// crate and in the `wizard`/`server`/`awg` slices must call this first;
/// failures are 403 even with a valid session.
pub fn guard_post(cx: &Cx) -> Result<()> {
    guard_host(cx)?;
    if csrf_ok(headers(cx)) {
        Ok(())
    } else {
        Err(forbidden().into())
    }
}

fn set_csrf_cookie(cx: &Cx) {
    let value = format!(
        "vpn_admin_csrf={}; Path=/; SameSite=Strict",
        csrf_token()
    );
    if let Ok(value) = header::HeaderValue::from_str(&value) {
        response_headers(cx).append(header::SET_COOKIE, value);
    }
}

/// Absolute paths of every `POST /api/*` mutation owned by this module.
/// The panel-record endpoints (`/api/save_server`, `/api/delete_server`)
/// and `/api/check_ssh` live in the `server` slice with the original Tauri
/// shapes; this list covers only what the envelope registers. Every listed
/// path requires [`guard_post`].
#[allow(dead_code)] // slice/test contract API, not called by the envelope itself
pub fn api_routes() -> &'static [&'static str] {
    &[
        "/api/save_host",
        "/api/delete_host",
        "/api/set_default_ssh_key",
        "/api/ensure_ssh_key",
        "/api/add_ssh_key",
    ]
}

// ---------------------------------------------------------------------------
// Blocking helper
// ---------------------------------------------------------------------------

/// Runs blocking/network `vpn-core` calls off the async runtime. Russian
/// error strings pass through unchanged.
pub async fn blocking<F, T>(f: F) -> Result<T>
where
    F: FnOnce() -> std::result::Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| topcoat::Error::msg(e.to_string()))?
        .map_err(topcoat::Error::msg)
}

// ---------------------------------------------------------------------------
// Router
// ---------------------------------------------------------------------------

/// Base builder with layout assets and the runtime layer. `main.rs` builds it
/// via [`router`]; slice modules are picked up by `.discover()`, so slices
/// never touch this file.
pub fn base_router() -> std::io::Result<RouterBuilder> {
    Ok(module_router!()
        .discover()
        .assets(AssetBundle::load()?)
        .layer(RuntimeLayer::new()))
}

pub fn router() -> std::io::Result<Router> {
    Ok(base_router()?.build())
}

// ---------------------------------------------------------------------------
// Overview entries (ports buildEntries() from ui/admin-gpui.js)
// ---------------------------------------------------------------------------

struct PanelView {
    id: String,
    name: String,
    url: String,
    ssh_target: Option<String>,
    panel_host: Option<String>,
    country: Option<String>,
    ssh_key: Option<String>,
}

struct Entry {
    key: String,
    name: String,
    hostname: String,
    country: Option<String>,
    host_id: Option<String>,
    host_ssh_target: Option<String>,
    host_ssh_key: Option<String>,
    panel: Option<PanelView>,
    has_awg: bool,
    awg_id: Option<String>,
    awg_port: Option<u16>,
}

impl Entry {
    fn ssh_target(&self) -> Option<&str> {
        self.host_ssh_target
            .as_deref()
            .or_else(|| self.panel.as_ref().and_then(|p| p.ssh_target.as_deref()))
    }
}

fn url_host(url: &str) -> String {
    url.split("://")
        .nth(1)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or(url)
        .to_owned()
}

fn panel_hostname(server: &vpn_core::Server) -> String {
    if let Some(target) = server.panel.ssh_target.as_deref() {
        return vpn_core::ssh_host(target).to_owned();
    }
    if let Some(host) = server.panel.panel_host.as_deref() {
        return host.to_owned();
    }
    url_host(&server.panel.url)
}

fn panel_view(s: &vpn_core::Server) -> PanelView {
    PanelView {
        id: s.id.clone(),
        name: s.panel.name.clone(),
        url: s.panel.url.clone(),
        ssh_target: s.panel.ssh_target.clone(),
        panel_host: s.panel.panel_host.clone(),
        country: s.country.clone(),
        ssh_key: s.panel.ssh_key.clone(),
    }
}

fn build_entries(
    hosts: Vec<vpn_core::hosts::Host>,
    panels: Vec<vpn_core::Server>,
    awg: Vec<vpn_core::amnezia::AwgServer>,
) -> Vec<Entry> {
    let mut entries: Vec<Entry> = hosts
        .into_iter()
        .map(|h| {
            let host_key = vpn_core::ssh_host(&h.ssh_target).to_lowercase();
            let panel = panels
                .iter()
                .find(|s| {
                    s.panel
                        .ssh_target
                        .as_deref()
                        .map(|t| vpn_core::ssh_host(t).to_lowercase() == host_key)
                        .unwrap_or(false)
                })
                .map(panel_view);
            let node = awg.iter().find(|s| {
                vpn_core::ssh_host(&s.ssh_target).to_lowercase() == host_key
            });
            Entry {
                key: h.id.clone(),
                hostname: vpn_core::ssh_host(&h.ssh_target).to_owned(),
                name: h.name.clone(),
                country: h.country.clone(),
                host_id: Some(h.id.clone()),
                host_ssh_target: Some(h.ssh_target.clone()),
                host_ssh_key: h.ssh_key.clone(),
                panel,
                has_awg: node.is_some(),
                awg_id: node.map(|s| s.id.clone()),
                awg_port: node.map(|s| s.port),
            }
        })
        .collect();
    // A panel without a host record gets its own entry (keyed by panel id).
    for s in &panels {
        let host_key = s
            .panel
            .ssh_target
            .as_deref()
            .map(|t| vpn_core::ssh_host(t).to_lowercase());
        let matched = entries.iter().any(|e| {
            host_key
                .as_deref()
                .is_some_and(|k| e.hostname.to_lowercase() == *k)
        });
        if !matched {
            entries.push(Entry {
                key: s.id.clone(),
                hostname: panel_hostname(s),
                name: s.panel.name.clone(),
                country: s.country.clone(),
                host_id: None,
                host_ssh_target: None,
                host_ssh_key: None,
                panel: Some(panel_view(s)),
                has_awg: false,
                awg_id: None,
                awg_port: None,
            });
        }
    }
    entries
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

#[derive(Deserialize)]
struct ServerQuery {
    server: Option<String>,
}

fn flag(code: &str) -> String {
    let mut chars = code.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some(a), Some(b), None)
            if a.is_ascii_alphabetic() && b.is_ascii_alphabetic() =>
        {
            [a, b]
                .iter()
                .map(|c| {
                    char::from_u32(0x1F1E6 + (c.to_ascii_uppercase() as u32 - u32::from(b'A')))
                        .unwrap_or('?')
                })
                .collect()
        }
        _ => "🌐".to_owned(),
    }
}

/// `<option>` list mirroring `fillSshKeySelect()` in `ui/admin-gpui.js`.
/// `selected=None` marks the automatic entry; stale `current` names are kept.
fn key_options(
    keys: &[vpn_core::SshKeyInfo],
    current: Option<&str>,
    default_key: Option<&str>,
    include_system: bool,
    prefer_app: bool,
) -> String {
    let auto_label = match default_key.filter(|d| !d.is_empty()) {
        Some(d) => format!("Ключ по умолчанию ({d})"),
        None => "Автоматически (ключ приложения или системный по умолчанию)".to_owned(),
    };
    let app_key = keys.iter().find(|k| k.app_key).map(|k| k.name.as_str());
    let selected = current.filter(|c| !c.is_empty()).or_else(|| {
        if prefer_app && default_key.filter(|d| !d.is_empty()).is_none() {
            app_key
        } else {
            None
        }
    });
    let mut out = String::new();
    out.push_str(&format!(
        "<option value=\"\"{}>{}</option>",
        if selected.is_none() { " selected" } else { "" },
        esc(&auto_label)
    ));
    if include_system {
        out.push_str(&format!(
            "<option value=\"@system\"{}>Системный ssh (как в терминале: agent и ключи по умолчанию)</option>",
            if selected == Some("@system") { " selected" } else { "" }
        ));
    }
    for k in keys {
        let label = format!(
            "{} · {}{}",
            k.name,
            k.kind,
            if k.comment.is_empty() {
                String::new()
            } else {
                format!(" · {}", k.comment)
            }
        );
        out.push_str(&format!(
            "<option value=\"{0}\"{1}>{2}</option>",
            esc(&k.name),
            if selected == Some(k.name.as_str()) {
                " selected"
            } else {
                ""
            },
            esc(&label)
        ));
    }
    if let Some(cur) = selected.filter(|c| {
        *c != "@system" && !keys.iter().any(|k| k.name == *c)
    }) {
        out.push_str(&format!(
            "<option value=\"{0}\" selected>{0} (не найден в ~/.ssh)</option>",
            esc(cur)
        ));
    }
    out
}

#[page("/")]
async fn index(cx: &Cx) -> Result<impl View + '_> {
    set_csrf_cookie(cx);
    let selected = parse_query_params::<ServerQuery>(cx)
        .map(|q| q.server)
        .unwrap_or_default()
        .filter(|s| !s.is_empty());
    let _ = std::fs::write("/tmp/dbg-index.txt", "pending");
    let (hosts, panels, nodes, keys, orphans, default_key) = blocking(|| {
        let hosts = vpn_core::hosts::list_hosts().unwrap_or_default();
        let panels = vpn_core::list_servers()?;
        let nodes = vpn_core::amnezia::list_servers().unwrap_or_default();
        Ok::<_, String>((
            hosts,
            panels,
            nodes,
            vpn_core::list_ssh_keys(),
            vpn_core::list_orphan_ssh_pubs(),
            vpn_core::get_default_ssh_key().unwrap_or(None),
        ))
    })
    .await?;
    let entries = build_entries(hosts, panels, nodes);
    let current = selected
        .as_deref()
        .and_then(|id| entries.iter().find(|e| e.key == *id));

    // ---- sidebar (mirrors renderServers()) ----
    let mut cards = String::new();
    if entries.is_empty() {
        cards.push_str("<p class=\"workspace-empty\">Серверов пока нет.</p>");
    }
    for e in &entries {
        let active = current.is_some_and(|c| c.key == e.key);
        let mut kinds = String::new();
        if e.panel.is_some() {
            kinds.push_str("<i>3x-ui</i>");
        }
        if e.has_awg {
            kinds.push_str("<i>AmneziaWG</i>");
        }
        cards.push_str(&format!(
            "<button type=\"button\" class=\"server-card\" aria-pressed=\"{}\" onclick=\"location.href='/?server={}'\"><span class=\"server-flag\">{}</span><span class=\"server-copy\"><strong>{}</strong><span class=\"country-label\" data-country=\"{}\" data-name=\"{}\"></span><span class=\"server-kinds\">{}</span></span></button>",
            active,
            esc(&e.key),
            flag(e.country.as_deref().unwrap_or("")),
            esc(&e.hostname),
            esc(e.country.as_deref().unwrap_or("")),
            esc(&e.name),
            kinds,
        ));
    }
    let sidebar = format!(
        "<div class=\"side-title\"><div class=\"brand-mark\">V</div><div><strong>Администрирование</strong><small>Серверы и подключения</small></div></div><div class=\"side-heading\"><span>Серверы</span><button id=\"add-server\" class=\"primary small\" type=\"button\">Добавить сервер</button></div><div id=\"servers\" class=\"server-list\">{}</div><p id=\"server-status\" class=\"status\" role=\"status\"></p><button id=\"open-import\" class=\"secondary small\" type=\"button\">Импорт конфигурации</button><button id=\"open-app-settings\" class=\"secondary small side-settings\" type=\"button\">Настройки приложения</button><p id=\"admin-build-info\" class=\"admin-build-info\">admin-topcoat</p>",
        cards
    );

    // ---- workspace header ----
    let title = current.map(|e| e.name.as_str()).unwrap_or("Выберите сервер");
    let subtitle = match current {
        Some(e) => format!(
            "{} · <span class=\"country-label\" data-country=\"{}\" data-name=\"{}\"></span>",
            esc(&e.hostname),
            esc(e.country.as_deref().unwrap_or("")),
            esc(&e.name)
        ),
        None => "Управление клиентами и подключениями".to_owned(),
    };
    let disabled = if current.is_some() { "" } else { " disabled" };
    let ssh_target = current.and_then(|e| e.ssh_target()).unwrap_or("");
    let workspace_data = match current {
        Some(e) => format!(
            " data-host-id=\"{}\" data-panel-id=\"{}\" data-ssh-target=\"{}\" data-ssh-key=\"{}\" data-awg-id=\"{}\" data-awg-port=\"{}\"",
            esc(e.host_id.as_deref().unwrap_or("")),
            esc(e.panel.as_ref().map(|p| p.id.as_str()).unwrap_or("")),
            esc(e.ssh_target().unwrap_or("")),
            esc(e.host_ssh_key.as_deref().unwrap_or("")),
            esc(e.awg_id.as_deref().unwrap_or("")),
            e.awg_port.map(|p| p.to_string()).unwrap_or_default(),
        ),
        None => String::new(),
    };
    let header = format!(
        "<header class=\"workspace-head\"><div><p class=\"eyebrow\">ВЫБРАННЫЙ СЕРВЕР</p><div class=\"server-title-row\"><h1 id=\"server-title\">{}</h1><button id=\"check-ssh\" class=\"secondary\" type=\"button\"{} data-target=\"{}\">Проверить SSH</button><button id=\"quick-edit\" class=\"secondary\" type=\"button\"{}>✎ Изменить</button><button id=\"header-delete-server\" class=\"danger\" type=\"button\"{}>Удалить сервер</button></div><p id=\"server-subtitle\" class=\"muted\">{}</p></div><button id=\"refresh-profiles\" class=\"icon-button\" type=\"button\" title=\"Обновить клиентов и inbound-ы\" aria-label=\"Обновить\">↻</button></header>",
        esc(title),
        disabled,
        esc(ssh_target),
        disabled,
        disabled,
        subtitle
    );

    // ---- quick edit (hidden) ----
    let quick_edit = format!(
        "<form id=\"quick-edit-form\" class=\"quick-edit-form\" hidden><label>Название<input id=\"quick-name\" required maxlength=\"128\" value=\"{}\"></label><label>Страна<select id=\"quick-country\" data-selected=\"{}\"></select></label><div class=\"quick-actions\"><button class=\"primary\" type=\"submit\">Сохранить</button><button id=\"quick-cancel\" class=\"secondary\" type=\"button\">Отмена</button></div></form>",
        esc(current.map(|e| e.name.as_str()).unwrap_or("")),
        esc(current.and_then(|e| e.country.as_deref()).unwrap_or("")),
    );

    // ---- deploy box ----
    let show_deploy = current.is_some_and(|e| {
        e.host_id.is_some() && (e.panel.is_none() || !e.has_awg)
    });
    let deploy = if show_deploy {
        let e = current.unwrap();
        let text = if e.panel.is_none() && !e.has_awg {
            "На сервере пока ничего не развёрнуто. Выберите, что установить:"
        } else {
            "Добавить на этот сервер:"
        };
        format!(
            "<div id=\"deploy-box\" class=\"deploy-box\"><span id=\"deploy-text\">{}</span><button id=\"deploy-3xui\" class=\"secondary small\" type=\"button\"{}>3x-ui (VLESS)</button><button id=\"deploy-awg\" class=\"secondary small\" type=\"button\"{}>AmneziaWG + WARP</button></div>",
            text,
            if e.panel.is_some() { " hidden" } else { "" },
            if e.has_awg { " hidden" } else { "" },
        )
    } else {
        "<div id=\"deploy-box\" class=\"deploy-box\" hidden><span id=\"deploy-text\"></span><button id=\"deploy-3xui\" class=\"secondary small\" type=\"button\">3x-ui (VLESS)</button><button id=\"deploy-awg\" class=\"secondary small\" type=\"button\">AmneziaWG + WARP</button></div>".to_owned()
    };

    // ---- tab panels (server-rendered empty states; slices fill lists) ----
    let has_panel = current.is_some_and(|e| e.panel.is_some());
    let has_awg = current.is_some_and(|e| e.has_awg);
    let profiles_state = match current {
        None => "<p class=\"empty-state\">Выберите сервер слева.</p>",
        Some(e) if e.has_awg => "",
        Some(_) => "<p class=\"empty-state\">3x-ui на этом сервере не установлен.</p>",
    };
    let inbounds_state = match current {
        None => "<p class=\"empty-state\">Выберите сервер слева.</p>",
        Some(_) => "<p class=\"empty-state\">Inbound-ы не загружены. Нажмите «Обновить».</p>",
    };
    let clients = format!(
        "<section id=\"tab-clients\" class=\"tab-panel\"><div class=\"section-head\"><div><h2>Клиенты</h2><p class=\"muted\">Сгруппированы по inbound-ам выбранной панели.</p></div></div><form id=\"create-client-form\" class=\"create-form\"{}><label>Inbound<select id=\"client-inbound\" required></select></label><label>Имя клиента<input id=\"client-name\" required maxlength=\"128\" pattern=\"[A-Za-z0-9@._+\\-]+\" placeholder=\"Например, phone\"></label><button class=\"primary\" type=\"submit\">Создать клиента</button></form><p id=\"client-status\" class=\"status\" role=\"status\"></p><div id=\"profiles\" class=\"inbound-groups\">{}</div><section id=\"awg-section\" class=\"inbound-group\" hidden><header class=\"group-head\"><h3 id=\"awg-title\">AmneziaWG + WARP</h3><span id=\"awg-count\"></span></header><div id=\"awg-clients\"></div><p id=\"awg-state\" class=\"hint\"></p></section><div id=\"client-share\" class=\"share-card\" hidden><button id=\"close-share\" class=\"close-button\" type=\"button\" aria-label=\"Закрыть\">×</button><h3>Подключение клиента</h3><label>Ссылка<input id=\"client-link\" readonly></label><button id=\"copy-link\" class=\"secondary\" type=\"button\">Скопировать ссылку</button></div></section>",
        if has_panel || has_awg { "" } else { " hidden" },
        profiles_state
    );
    let inbounds = format!(
        "<section id=\"tab-inbounds\" class=\"tab-panel\" hidden><div class=\"section-head\"><div><h2>Inbound-ы</h2><p class=\"muted\">Подключения, настроенные в панели.</p></div></div><button id=\"open-inbound-template\" class=\"primary\" type=\"button\">Создать из шаблона</button><form id=\"inbound-template-form\" class=\"settings-form\" hidden><label>Шаблон<select id=\"admin-template\"></select></label><label>Название<input id=\"admin-inbound-remark\" required></label><label>Порт<input id=\"admin-inbound-port\" type=\"number\" min=\"1\" max=\"65535\" required></label><label>SNI / домен<input id=\"admin-inbound-sni\" required></label><label>Путь XHTTP<input id=\"admin-inbound-path\" required></label><button id=\"admin-random-path\" class=\"secondary\" type=\"button\">Случайный путь</button><button class=\"primary\" type=\"submit\">Создать inbound</button><p id=\"inbound-template-status\" class=\"status\" role=\"status\"></p></form><div id=\"awg-inbound\" class=\"inbound-item\" hidden><span id=\"awg-inbound-port\" class=\"inbound-port\"></span><span class=\"inbound-copy\"><strong>AmneziaWG + WARP</strong><span>UDP · выход через Cloudflare WARP</span></span><span class=\"badge\">Включён</span><button id=\"awg-uninstall\" class=\"danger\" type=\"button\">Удалить с сервера</button></div><div id=\"inbounds\" class=\"inbound-list\">{}</div></section>",
        inbounds_state
    );
    let settings = match current.and_then(|e| e.panel.as_ref()) {
        Some(p) => format!(
            "<section id=\"tab-settings\" class=\"tab-panel\" hidden><div class=\"section-head\"><div><h2>Настройки сервера</h2><p class=\"muted\">Адрес и локальные параметры панели.</p></div></div><div id=\"warp-box\" class=\"warp-box\" hidden><div><strong>Выход трафика</strong><p id=\"warp-state\" class=\"muted\">Проверяем…</p></div><button id=\"warp-toggle\" class=\"secondary\" type=\"button\" disabled>…</button></div><p id=\"panel-settings-note\" class=\"hint\" hidden>Настройки панели появятся после установки 3x-ui. Название и страну можно изменить кнопкой «Изменить» вверху.</p><form id=\"edit-form\" class=\"settings-form\" data-panel-id=\"{}\"><label>Название<input id=\"name\" required maxlength=\"128\" value=\"{}\"></label><label>Страна<select id=\"country\" data-selected=\"{}\"></select></label><label>Адрес панели<input id=\"url\" type=\"url\" required value=\"{}\"></label><label>SSH (необязательно)<input id=\"ssh-target\" placeholder=\"root@server.example.com или root@server.example.com:2222\" value=\"{}\"></label><label>SSH-ключ сервера<select id=\"ssh-keyfile\">{}</select></label><p id=\"ssh-orphan\" class=\"hint\"{}>{}</p><p class=\"hint\">Для локальной панели используется SSH-туннель. Сервер должен быть добавлен в known_hosts.</p><label>Домен панели (необязательно)<input id=\"panel-host\" placeholder=\"panel.example.com\" value=\"{}\"></label><label>Новый API-токен<input id=\"token\" type=\"password\" autocomplete=\"off\" placeholder=\"Пусто — оставить прежний токен\"></label><p class=\"hint\">Токен хранится в связке ключей macOS.</p><button class=\"primary\" type=\"submit\">Сохранить изменения</button><p id=\"settings-status\" class=\"status\" role=\"status\"></p></form><div class=\"danger-zone\"><div><strong>Удалить сервер</strong><p class=\"muted\">Также удалятся токен и локальный кэш профилей.</p></div><button id=\"delete-server\" class=\"danger\" type=\"button\">Удалить</button></div></section>",
            esc(&p.id),
            esc(&p.name),
            esc(p.country.as_deref().unwrap_or("")),
            esc(&p.url),
            esc(p.ssh_target.as_deref().unwrap_or("")),
            key_options(&keys, p.ssh_key.as_deref(), default_key.as_deref(), true, false),
            if orphans.is_empty() { " hidden" } else { "" },
            if orphans.is_empty() { String::new() } else { format!("Без приватной половины: {}", esc(&orphans.join(", "))) },
            esc(p.panel_host.as_deref().unwrap_or("")),
        ),
        None => "<section id=\"tab-settings\" class=\"tab-panel\" hidden><div class=\"section-head\"><div><h2>Настройки сервера</h2><p class=\"muted\">Адрес и локальные параметры панели.</p></div></div><p id=\"panel-settings-note\" class=\"hint\">Настройки панели появятся после установки 3x-ui. Название и страну можно изменить кнопкой «Изменить» вверху.</p></section>".to_owned(),
    };
    let tabs = "<nav class=\"tabs\" aria-label=\"Разделы сервера\"><button class=\"tab active\" data-tab=\"clients\" type=\"button\">Клиенты</button><button class=\"tab\" data-tab=\"inbounds\" type=\"button\">Inbound-ы</button><button class=\"tab\" data-tab=\"settings\" type=\"button\">Настройки</button></nav>";
    let workspace = format!(
        "<section class=\"workspace\"{}>{}{}{}{}{}{}</section>",
        workspace_data, header, quick_edit, deploy, tabs, clients, format!("{}{}", inbounds, settings)
    );

    // ---- modals (host + app settings + ssh check are live; wizard/awg/import shells stay hidden for their slices) ----
    let host_modal = format!(
        "<div id=\"host-modal\" class=\"modal\" hidden><section class=\"dialog\" role=\"dialog\" aria-modal=\"true\" aria-labelledby=\"host-title\"><header class=\"dialog-head\"><div><p class=\"eyebrow\">НОВЫЙ СЕРВЕР</p><h2 id=\"host-title\">Добавить сервер</h2></div><button id=\"host-close\" class=\"close-button\" type=\"button\" aria-label=\"Закрыть\">×</button></header><form id=\"host-form\" class=\"wizard-step\"><label>Название<input id=\"host-name\" required maxlength=\"128\" placeholder=\"Например, Амстердам\"></label><label>Страна<select id=\"host-country\" data-selected=\"\"></select></label><label>SSH-цель<input id=\"host-ssh\" required placeholder=\"root@server.example.com или root@server.example.com:2222\"></label><label>SSH-ключ для управления<select id=\"host-key\">{}</select></label><label>SSH-пароль (проверка + установка ключа)<input id=\"host-ssh-password\" type=\"password\" autocomplete=\"off\" spellcheck=\"false\"></label><p class=\"hint\">С паролем: проверим SSH, добавим публичный ключ на сервер и запишем. Без пароля: проверим вход по ключу и запишем, только если работает. Пароль нигде не сохраняется.</p><p id=\"host-status\" class=\"status\" role=\"status\"></p><footer class=\"dialog-actions\"><button class=\"primary\" type=\"submit\">Проверить и сохранить</button><button id=\"host-cancel\" class=\"secondary\" type=\"button\">Отмена</button></footer></form></section></div>",
        key_options(&keys, None, default_key.as_deref(), true, true)
    );
    let app_settings_modal = format!(
        "<div id=\"app-settings-modal\" class=\"modal\" hidden><section class=\"dialog\" role=\"dialog\" aria-modal=\"true\" aria-labelledby=\"app-settings-title\"><header class=\"dialog-head\"><div><p class=\"eyebrow\">ПРИЛОЖЕНИЕ</p><h2 id=\"app-settings-title\">Настройки приложения</h2></div><button id=\"app-settings-close\" class=\"close-button\" type=\"button\" aria-label=\"Закрыть\">×</button></header><div class=\"wizard-step\"><label>SSH-ключ по умолчанию<select id=\"default-ssh-key\">{}</select></label><p class=\"hint\">Используется для туннеля к панелям и установки, когда у сервера не выбран свой ключ. Ключ из ~/.ssh с парным .pub; приватный ключ приложение не читает.</p><p id=\"default-ssh-orphan\" class=\"hint\"{}>{}</p></div><p id=\"app-settings-status\" class=\"status\" role=\"status\"></p><footer class=\"dialog-actions\"><button id=\"app-settings-save\" class=\"primary\" type=\"button\">Сохранить</button></footer></section></div>",
        key_options(&keys, None, None, false, false).replace(
            &format!("<option value=\"\"{}>", if default_key.as_deref().filter(|d| !d.is_empty()).is_none() { " selected" } else { "" }),
            "<option value=\"\">Автоматически (ключ приложения или системный по умолчанию)</option>"
        ),
        if orphans.is_empty() { " hidden" } else { "" },
        if orphans.is_empty() { String::new() } else { format!("Без приватной половины: {}", esc(&orphans.join(", "))) },
    );
    let ssh_check_modal = format!(
        "<div id=\"ssh-check-modal\" class=\"modal\" hidden><section class=\"dialog\" role=\"dialog\" aria-modal=\"true\" aria-labelledby=\"ssh-check-title\"><header class=\"dialog-head\"><h2 id=\"ssh-check-title\">Проверить SSH</h2><button id=\"ssh-check-close\" class=\"close-button\" type=\"button\" aria-label=\"Закрыть\">×</button></header><form id=\"ssh-check-form\" class=\"wizard-step\"><p id=\"ssh-check-target\" class=\"hint\">{}</p><label>SSH-пароль (оставьте пустым для входа по ключу)<input id=\"ssh-check-password\" type=\"password\" autocomplete=\"off\"></label><p id=\"ssh-check-status\" class=\"status\" role=\"status\"></p><footer class=\"dialog-actions\"><button id=\"ssh-check-submit\" class=\"primary\" type=\"submit\">Проверить</button><button id=\"ssh-add-key\" class=\"secondary\" type=\"button\">Добавить SSH-ключ</button><button id=\"ssh-check-cancel\" class=\"secondary\" type=\"button\">Закрыть</button></footer></form></section></div>",
        esc(if ssh_target.is_empty() { "—" } else { ssh_target })
    );

    let inline_js = Unescaped::new_unchecked(
        r#"
const csrf = document.querySelector('meta[name=csrf-token]').content;
const ws = document.querySelector('section.workspace');
async function api(path, body) {
  const r = await fetch(path, {method: 'POST', headers: {'Content-Type': 'application/json', 'X-CSRF-Token': csrf}, body: JSON.stringify(body || {})});
  const t = await r.text();
  if (!r.ok) throw new Error(r.status === 403 ? 'Доступ запрещён — обновите страницу и повторите.' : (t || ('HTTP ' + r.status)));
  return t ? JSON.parse(t) : null;
}
const countryCodes = 'AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BM BN BO BQ BR BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MQ MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW SA SB SC SD SE SG SI SK SL SM SN SO SR SS ST SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM US UY UZ VA VC VE VG VI VN VU WF WS YE YT ZA ZM ZW'.split(' ');
const countryNames = new Intl.DisplayNames(['ru'], {type:'region'});
function flag(code) { return code && /^[A-Z]{2}$/.test(code) ? String.fromCodePoint(...[...code].map(c => 127397 + c.charCodeAt(0))) : ''; }
function fillCountries(select) { const cur = select.dataset.selected || ''; select.replaceChildren(); const blank = document.createElement('option'); blank.value = ''; blank.textContent = 'Не указана'; select.append(blank); countryCodes.map(code => ({code, name: countryNames.of(code)})).sort((a, b) => a.name.localeCompare(b.name, 'ru')).forEach(({code, name}) => { const o = document.createElement('option'); o.value = code; o.textContent = `${code} — ${name}`; select.append(o); }); select.value = cur; }
document.querySelectorAll('select[data-selected]').forEach(fillCountries);
document.querySelectorAll('.country-label').forEach(el => { const c = el.dataset.country; el.textContent = c ? `${flag(c)} ${countryNames.of(c)}` : (el.dataset.name || ''); });
function note(id, text) { const el = document.getElementById(id); if (el) el.textContent = text; }
const sliceNote = 'Раздел в работе (срезы server/wizard/awg).';
// tabs
document.querySelectorAll('.tab').forEach(b => b.addEventListener('click', () => {
  document.querySelectorAll('.tab').forEach(x => x.classList.toggle('active', x === b));
  document.querySelectorAll('.tab-panel').forEach(p => { p.hidden = p.id !== 'tab-' + b.dataset.tab; });
}));
// modals
function openModal(id) { document.getElementById(id).hidden = false; }
function closeModal(id) { document.getElementById(id).hidden = true; }
document.getElementById('add-server').addEventListener('click', () => { note('host-status', ''); openModal('host-modal'); });
document.getElementById('host-close').addEventListener('click', () => closeModal('host-modal'));
document.getElementById('host-cancel').addEventListener('click', () => closeModal('host-modal'));
document.getElementById('host-modal').addEventListener('click', e => { if (e.target.id === 'host-modal') closeModal('host-modal'); });
document.getElementById('open-app-settings').addEventListener('click', () => { note('app-settings-status', ''); openModal('app-settings-modal'); });
document.getElementById('app-settings-close').addEventListener('click', () => closeModal('app-settings-modal'));
document.getElementById('app-settings-modal').addEventListener('click', e => { if (e.target.id === 'app-settings-modal') closeModal('app-settings-modal'); });
document.getElementById('check-ssh').addEventListener('click', () => { note('ssh-check-status', ''); openModal('ssh-check-modal'); });
document.getElementById('ssh-check-close').addEventListener('click', () => closeModal('ssh-check-modal'));
document.getElementById('ssh-check-cancel').addEventListener('click', () => closeModal('ssh-check-modal'));
document.getElementById('ssh-check-modal').addEventListener('click', e => { if (e.target.id === 'ssh-check-modal') closeModal('ssh-check-modal'); });
// slice stubs
for (const [id, target, msg] of [['open-import', 'import-status', sliceNote], ['open-inbound-template', 'inbound-template-status', sliceNote]]) {
  document.getElementById(id)?.addEventListener('click', () => note(target, msg));
}
// live lists: cached on open, live from the panel on refresh
function renderOverviewLists(inbounds, profiles) {
  const sel = document.getElementById('client-inbound');
  if (sel) { sel.replaceChildren(); inbounds.forEach(i => { const o = document.createElement('option'); o.value = String(i.id); o.textContent = `${i.remark || 'Inbound'} · ${i.protocol} · порт ${i.port}`; sel.append(o); }); ensureAwgOption(); }
  const box = document.getElementById('inbounds');
  if (box) {
    box.replaceChildren();
    if (!inbounds.length) { const p = document.createElement('p'); p.className = 'empty-state'; p.textContent = 'Inbound-ы не найдены. Нажмите «Обновить».'; box.append(p); }
    inbounds.forEach(i => {
      const d = document.createElement('div'); d.className = 'inbound-item';
      const port = document.createElement('span'); port.className = 'inbound-port'; port.textContent = String(i.port); d.append(port);
      const copy = document.createElement('span'); copy.className = 'inbound-copy';
      const name = document.createElement('strong'); name.textContent = i.remark || ('Inbound ' + i.id); copy.append(name);
      const sub = document.createElement('span'); sub.textContent = `${i.protocol} · ID ${i.id}`; copy.append(sub);
      d.append(copy);
      if (!i.enable) { const b = document.createElement('span'); b.className = 'badge'; b.textContent = 'Выключен'; d.append(b); }
      box.append(d);
    });
  }
  const groups = document.getElementById('profiles');
  if (groups) {
    groups.replaceChildren();
    const members = new Map();
    profiles.forEach(c => { if (!members.has(c.inbound_id)) members.set(c.inbound_id, []); members.get(c.inbound_id).push(c); });
    inbounds.forEach(i => {
      const g = document.createElement('section'); g.className = 'inbound-group';
      const h = document.createElement('header'); h.className = 'group-head';
      const t = document.createElement('h3'); t.textContent = `${i.remark || 'Inbound'} · ${i.protocol} · порт ${i.port}`; h.append(t); g.append(h);
      const list = members.get(i.id) || [];
      if (!list.length) { const p = document.createElement('p'); p.className = 'muted'; p.textContent = 'Клиентов нет.'; g.append(p); }
      list.forEach(c => {
        const row = document.createElement('div'); row.className = 'client-row';
        const id = document.createElement('span'); id.className = 'client-identity'; id.textContent = c.email; row.append(id);
        const tp = document.createElement('span'); tp.className = 'client-type'; tp.textContent = `${c.protocol || ''} · ${c.transport || ''}`; row.append(tp);
        const a = document.createElement('a'); a.href = '/servers/' + encodeURIComponent(ws.dataset.panelId) + '?tab=clients&qr=' + encodeURIComponent(c.email) + '&qr_inbound=' + encodeURIComponent(c.inbound_id); a.textContent = 'QR'; row.append(a);
        const cp = document.createElement('button'); cp.type = 'button'; cp.className = 'secondary'; cp.textContent = 'Ссылка'; cp.title = 'Скопировать ссылку в буфер обмена'; cp.addEventListener('click', () => copyClientLink(i.id, c.email, false)); row.append(cp);
        const op = document.createElement('button'); op.type = 'button'; op.className = 'secondary'; op.textContent = 'В VPN'; op.title = 'Открыть ссылку в VPN-приложении'; op.addEventListener('click', () => copyClientLink(i.id, c.email, true)); row.append(op);
        g.append(row);
      });
      groups.append(g);
    });
  }
}
async function copyClientLink(inboundId, email, openInApp) {
  if (!ws.dataset.panelId) return;
  const body = {serverId: ws.dataset.panelId, inboundId: inboundId, email: email};
  try {
    if (openInApp) {
      note('client-status', 'Передаём конфигурацию в VPN-приложение…');
      const r = await api('/api/push_client', body);
      if (!r.ok) throw new Error(r.error || 'Не удалось передать конфигурацию');
      note('client-status', String(r.data || 'Конфигурация передана.'));
      return;
    }
    note('client-status', 'Получаем ссылку…');
    const r = await api('/api/client_qr', body);
    if (!r.ok) throw new Error(r.error || 'Не удалось получить ссылку');
    await navigator.clipboard.writeText(r.data.link);
    note('client-status', 'Ссылка скопирована.');
  } catch (e) { note('client-status', String((e && e.message) || e)); }
}
async function loadOverviewLists(live) {
  if (!ws.dataset.panelId) return;
  const q = {serverId: ws.dataset.panelId};
  if (live) await api('/api/refresh_client_profiles', q);
  const ib = await api(live ? '/api/list_inbounds' : '/api/cached_server_inbounds', q);
  if (!ib.ok) throw new Error(ib.error || 'Не удалось загрузить inbound-ы');
  const pf = await api('/api/list_client_profiles', q);
  if (!pf.ok) throw new Error(pf.error || 'Не удалось загрузить клиентов');
  renderOverviewLists(ib.data || [], pf.data || []);
}
function ensureAwgOption() {
  const sel = document.getElementById('client-inbound');
  if (!sel || !ws.dataset.awgId || [...sel.options].some(o => o.value === 'awg')) return;
  const o = document.createElement('option'); o.value = 'awg';
  o.textContent = 'AmneziaWG + WARP' + (ws.dataset.awgPort ? ' · UDP ' + ws.dataset.awgPort : '');
  sel.append(o);
}
async function loadAwgSection() {
  const sec = document.getElementById('awg-section');
  if (!sec) return;
  if (!ws.dataset.awgId) { sec.hidden = true; return; }
  sec.hidden = false; ensureAwgOption();
  document.getElementById('awg-title').textContent = 'AmneziaWG + WARP' + (ws.dataset.awgPort ? ' · UDP ' + ws.dataset.awgPort : '');
  const box = document.getElementById('awg-clients');
  try {
    const r = await api('/api/awg_clients', {id: ws.dataset.awgId});
    if (!r.ok) throw new Error(r.error || 'Не удалось загрузить клиентов AWG');
    const clients = r.clients || [];
    document.getElementById('awg-count').textContent = String(clients.length);
    box.replaceChildren();
    if (!clients.length) { const p = document.createElement('p'); p.className = 'muted'; p.textContent = 'Клиентов нет.'; box.append(p); }
    clients.forEach(c => {
      const row = document.createElement('div'); row.className = 'client-row';
      const id = document.createElement('span'); id.className = 'client-identity'; id.textContent = c.name; row.append(id);
      const tp = document.createElement('span'); tp.className = 'client-type'; tp.textContent = 'AmneziaWG · WARP · ' + (c.address || ''); row.append(tp);
      const det = document.createElement('div'); det.hidden = true; box.append(row); box.append(det);
      let cfg = null;
      async function config() {
        if (cfg) return cfg;
        const r = await api('/api/awg_client_config', {id: ws.dataset.awgId, client: c.name});
        if (!r.ok) throw new Error(r.error || 'Не удалось получить конфигурацию');
        cfg = r; return cfg;
      }
      const qr = document.createElement('button'); qr.type = 'button'; qr.className = 'secondary'; qr.textContent = 'QR';
      qr.addEventListener('click', async () => {
        try {
          if (det.hidden) {
            const r = await config();
            det.replaceChildren();
            const img = document.createElement('img'); img.alt = 'QR-код клиента ' + c.name;
            img.src = 'data:image/svg+xml;utf8,' + encodeURIComponent(r.qr_svg);
            img.className = 'awg-qr'; det.append(img);
            const inp = document.createElement('input'); inp.type = 'text'; inp.readOnly = true; inp.value = r.link; det.append(inp);
          }
          det.hidden = !det.hidden;
        } catch (e) { note('client-status', String((e && e.message) || e)); }
      });
      row.append(qr);
      const cp = document.createElement('button'); cp.type = 'button'; cp.className = 'secondary'; cp.textContent = 'Ссылка'; cp.title = 'Скопировать ссылку в буфер обмена';
      cp.addEventListener('click', async () => {
        try { const r = await config(); await navigator.clipboard.writeText(r.link); note('client-status', 'Ссылка скопирована.'); }
        catch (e) { note('client-status', String((e && e.message) || e)); }
      });
      row.append(cp);
      const push = document.createElement('button'); push.type = 'button'; push.className = 'secondary'; push.textContent = 'В VPN'; push.title = 'Закрепить на главном экране VPN-клиента';
      push.addEventListener('click', async () => {
        try {
          note('client-status', 'Закрепляем в VPN-клиенте…');
          const r = await api('/api/awg_set_pinned', {id: ws.dataset.awgId, client: c.name, pinned: true});
          if (!r.ok) throw new Error(r.error || 'Не удалось закрепить');
          note('client-status', 'Клиент ' + c.name + ' закреплён на главном экране VPN-клиента.');
        } catch (e) { note('client-status', String((e && e.message) || e)); }
      });
      row.append(push);
    });
    note('awg-state', '');
  } catch (e) { note('awg-state', String((e && e.message) || e)); }
}
document.getElementById('refresh-profiles')?.addEventListener('click', async () => {
  if (!ws.dataset.panelId && !ws.dataset.awgId) { note('client-status', 'Сначала выберите сервер слева.'); return; }
  note('client-status', 'Обновляем…');
  try { if (ws.dataset.panelId) await loadOverviewLists(true); await loadAwgSection(); note('client-status', 'Клиенты и inbound-ы обновлены.'); }
  catch (e) { note('client-status', String((e && e.message) || e)); }
});
if (ws.dataset.panelId) loadOverviewLists(false).catch(e => note('client-status', String((e && e.message) || e)));
if (ws.dataset.awgId) loadAwgSection().catch(e => note('awg-state', String((e && e.message) || e)));
document.getElementById('deploy-3xui')?.addEventListener('click', () => {
  if (ws.dataset.hostId) location.href = '/wizard?host=' + encodeURIComponent(ws.dataset.hostId);
  else note('server-status', 'Сначала выберите сервер слева.');
});
document.getElementById('deploy-awg')?.addEventListener('click', () => {
  if (!ws.dataset.sshTarget) { note('server-status', 'Сначала выберите сервер слева.'); return; }
  const name = document.getElementById('server-title').textContent.trim() || '';
  location.href = '/awg?target=' + encodeURIComponent(ws.dataset.sshTarget) + (name && name !== 'Выберите сервер' ? '&name=' + encodeURIComponent(name) : '') + (ws.dataset.sshKey ? '&key=' + encodeURIComponent(ws.dataset.sshKey) : '');
});
document.getElementById('create-client-form')?.addEventListener('submit', async e => {
  e.preventDefault();
  const sel = document.getElementById('client-inbound');
  const name = document.getElementById('client-name').value.trim();
  if (!name) return;
  try {
    if (sel.value === 'awg') {
      if (!ws.dataset.awgId) throw new Error('На этом сервере нет AmneziaWG.');
      note('client-status', 'Создаём клиента AmneziaWG…');
      const r = await api('/api/awg_add_client', {id: ws.dataset.awgId, client: name});
      if (!r.ok) throw new Error(r.error || 'Не удалось создать клиента');
      document.getElementById('client-name').value = '';
      try { await navigator.clipboard.writeText(r.link); } catch {}
      note('client-status', 'Клиент ' + name + ' создан, ссылка скопирована. Конфиг: ' + (r.path || ''));
      await loadAwgSection();
      return;
    }
    if (!ws.dataset.panelId) throw new Error('Сначала выберите сервер слева.');
    note('client-status', 'Создаём клиента…');
    const r = await api('/api/create_client', {serverId: ws.dataset.panelId, inboundId: Number(sel.value), email: name});
    if (!r.ok) throw new Error(r.error || 'Не удалось создать клиента');
    document.getElementById('client-name').value = '';
    note('client-status', String(r.data || ('Клиент ' + name + ' создан.')));
    await loadOverviewLists(false);
  } catch (err) { note('client-status', String((err && err.message) || err)); }
});
document.getElementById('inbound-template-form')?.addEventListener('submit', e => { e.preventDefault(); note('inbound-template-status', sliceNote); });
// quick edit
document.getElementById('quick-edit')?.addEventListener('click', () => { document.getElementById('quick-edit-form').hidden = false; });
document.getElementById('quick-cancel')?.addEventListener('click', () => { document.getElementById('quick-edit-form').hidden = true; });
document.getElementById('quick-edit-form')?.addEventListener('submit', async e => {
  e.preventDefault();
  if (!ws.dataset.hostId) return;
  try { await api('/api/save_host', {id: ws.dataset.hostId, name: document.getElementById('quick-name').value, ssh_target: ws.dataset.sshTarget, ssh_key: ws.dataset.sshKey || null, country: document.getElementById('quick-country').value || null}); location.reload(); }
  catch (err) { note('server-status', 'Не удалось сохранить: ' + err.message); }
});
// settings form (panel record)
document.getElementById('edit-form')?.addEventListener('submit', async e => {
  e.preventDefault();
  const f = e.target;
  try {
    const body = {id: f.dataset.panelId || null, name: document.getElementById('name').value, url: document.getElementById('url').value, token: document.getElementById('token').value, sshTarget: document.getElementById('ssh-target').value.trim() || null, panelHost: document.getElementById('panel-host').value.trim() || null, country: document.getElementById('country').value || null, sshKey: document.getElementById('ssh-keyfile').value || null};
    const r = await api('/api/save_server', body);
    if (!r.ok) throw new Error(r.error || 'Не удалось сохранить панель');
    const server = r.data;
    document.getElementById('token').value = '';
    if (ws.dataset.hostId && document.getElementById('ssh-target').value.trim()) await api('/api/save_host', {id: ws.dataset.hostId, name: document.getElementById('name').value, ssh_target: document.getElementById('ssh-target').value.trim(), ssh_key: document.getElementById('ssh-keyfile').value || null, country: document.getElementById('country').value || null});
    location.href = '/?server=' + (ws.dataset.hostId || server.id);
  } catch (err) { note('settings-status', 'Не удалось сохранить: ' + err.message); }
});
// two-step delete
let deleteArmed = false, deleteTimer = null;
async function deleteEntry(button) {
  if (!deleteArmed) { deleteArmed = true; button.textContent = 'Точно удалить?'; note('server-status', 'Запись сервера будет удалена. Нажмите ещё раз для подтверждения.'); clearTimeout(deleteTimer); deleteTimer = setTimeout(() => { deleteArmed = false; button.textContent = 'Удалить сервер'; note('server-status', ''); }, 5000); return; }
  clearTimeout(deleteTimer); deleteArmed = false; button.disabled = true;
  try {
    if (ws.dataset.hostId) await api('/api/delete_host', {id: ws.dataset.hostId});
    if (ws.dataset.panelId) { const r = await api('/api/delete_server', {server_id: ws.dataset.panelId}); if (!r.ok) throw new Error(r.error || 'Не удалось удалить панель'); }
    location.href = '/';
  } catch (err) { note('server-status', 'Не удалось удалить: ' + err.message); button.disabled = false; }
}
document.getElementById('header-delete-server')?.addEventListener('click', e => deleteEntry(e.target));
document.getElementById('delete-server')?.addEventListener('click', e => deleteEntry(e.target));
// host create
async function saveHost() {
  const status = document.getElementById('host-status');
  const pwEl = document.getElementById('host-ssh-password');
  try {
    const target = document.getElementById('host-ssh').value.trim();
    let key = document.getElementById('host-key').value || null;
    const password = pwEl.value || null;
    if (!password) {
      status.textContent = 'Пароля нет — проверяем вход по ключу…';
      const checked = await api('/api/check_ssh', {target, password: null, sshKey: key});
      if (!checked || checked.ok !== true) throw new Error('Вход по ключу не работает. Введите SSH-пароль, чтобы проверить доступ и добавить ключ.');
      status.textContent = 'Вход по ключу работает, сохраняем…';
    } else {
      if (!key) {
        status.textContent = 'SSH-ключа нет — создаём ключ приложения…';
        const created = await api('/api/ensure_ssh_key', {key: null});
        key = created.name;
      }
      status.textContent = 'Проверяем SSH…';
      const checked = await api('/api/check_ssh', {target, password, sshKey: key});
      if (!checked || checked.ok !== true) throw new Error((checked && checked.error) || 'SSH-проверка не пройдена.');
      status.textContent = 'Добавляем ключ на сервер…';
      await api('/api/add_ssh_key', {target, password, ssh_key: key});
    }
    const host = await api('/api/save_host', {name: document.getElementById('host-name').value, ssh_target: target, ssh_key: key, country: document.getElementById('host-country').value || null});
    closeModal('host-modal'); location.href = '/?server=' + host.id;
  } catch (err) { status.textContent = 'Не удалось сохранить: ' + err.message; }
  finally { pwEl.value = ''; }
}
document.getElementById('host-form')?.addEventListener('submit', e => { e.preventDefault(); saveHost(); });
// app settings
document.getElementById('app-settings-save')?.addEventListener('click', async () => {
  const button = document.getElementById('app-settings-save'); button.disabled = true;
  try { const value = document.getElementById('default-ssh-key').value || null; await api('/api/set_default_ssh_key', {key: value}); note('app-settings-status', value ? `Ключ по умолчанию: ${value}` : 'Выбран автоматический режим.'); }
  catch (err) { note('app-settings-status', 'Не удалось сохранить: ' + err.message); }
  finally { button.disabled = false; }
});
// ssh check + key add
document.getElementById('ssh-check-form')?.addEventListener('submit', async e => {
  e.preventDefault();
  const target = document.getElementById('check-ssh').dataset.target;
  try { const r = await api('/api/check_ssh', {target, password: document.getElementById('ssh-check-password').value || null, sshKey: ws.dataset.sshKey || null}); if (!r.ok) throw new Error(r.error); note('ssh-check-status', r.data); }
  catch (err) { note('ssh-check-status', 'Не удалось проверить: ' + err.message); }
});
document.getElementById('ssh-add-key')?.addEventListener('click', async () => {
  const target = document.getElementById('check-ssh').dataset.target;
  const password = document.getElementById('ssh-check-password').value;
  if (!password) { note('ssh-check-status', 'Введите SSH-пароль, чтобы добавить ключ.'); return; }
  try { const r = await api('/api/add_ssh_key', {target, password, ssh_key: ws.dataset.sshKey || null}); note('ssh-check-status', r.message); }
  catch (err) { note('ssh-check-status', 'Не удалось добавить ключ: ' + err.message); }
});
"#
        .to_owned(),
    );

    Ok(view! {
        <html lang="ru">
        <head>
            <meta charset="utf-8">
            <meta name="viewport" content="width=device-width, initial-scale=1">
            <title>"Администрирование VPN"</title>
            <link rel="stylesheet" href=(ADMIN_CSS)>
            <meta name="csrf-token" content=(csrf_token())>
            dev::script()
        </head>
        <body>
            <main class="admin-app">
                <aside class="sidebar">(Unescaped::new_unchecked(sidebar))</aside>
                (Unescaped::new_unchecked(workspace))
            </main>
            (Unescaped::new_unchecked(host_modal))
            (Unescaped::new_unchecked(app_settings_modal))
            (Unescaped::new_unchecked(ssh_check_modal))
            <script>(inline_js)</script>
        </body>
        </html>
    })
}

/// Server detail placeholder (slices 2–4 fill it): tabs for clients/inbounds/
/// settings plus the wizard and AmneziaWG sections, selected via
/// `?server=<id>`. Keep the props; replace the body in the `server` slice.
#[component]
pub async fn server_detail(cx: &Cx, entry_key: String) -> Result<impl View + '_> {
    let _ = cx;
    Ok(view! {
        <section>
            <p>"Детали сервера подключат срезы server/wizard/awg."</p>
            <p>(entry_key)</p>
        </section>
    })
}

// ---------------------------------------------------------------------------
// Host CRUD API (thin over vpn-core::hosts, plus panel records)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SaveHost {
    id: Option<String>,
    name: String,
    ssh_target: String,
    ssh_key: Option<String>,
    country: Option<String>,
}

#[derive(Deserialize)]
struct IdBody {
    id: String,
}

#[derive(Serialize)]
struct OkBody {
    ok: bool,
}

/// Auto-generates the app key on host-create-with-password flow when no usable
/// key exists: skipped when the requested key is `@system`, already known in
/// `~/.ssh`, when a usable default key is set, or when any key exists at all.
fn key_for_new_host(requested: Option<String>) -> std::result::Result<Option<String>, String> {
    let requested = requested.filter(|s| !s.is_empty());
    if requested.as_deref() == Some(vpn_core::SYSTEM_SSH_KEY) {
        return Ok(requested);
    }
    let keys = vpn_core::list_ssh_keys();
    let known = requested
        .as_deref()
        .is_some_and(|n| keys.iter().any(|k| k.name == n));
    if known || vpn_core::default_ssh_key().is_some() || !keys.is_empty() {
        return Ok(requested);
    }
    Ok(Some(vpn_core::ensure_ssh_key(None)?.name))
}

#[route(POST "/api/save_host")]
async fn api_save_host(cx: &Cx, Json(input): Json<SaveHost>) -> Result<Json<vpn_core::hosts::Host>> {
    guard_post(cx)?;
    blocking(move || {
        let create = input.id.as_deref().map(|s| s.is_empty()).unwrap_or(true);
        let id = input.id.filter(|s| !s.is_empty());
        let key = if create {
            key_for_new_host(input.ssh_key)?
        } else {
            input.ssh_key
        };
        vpn_core::hosts::save_host(id, &input.name, &input.ssh_target, key, input.country)
    })
    .await
    .map(Json)
}

#[route(POST "/api/delete_host")]
async fn api_delete_host(cx: &Cx, Json(input): Json<IdBody>) -> Result<Json<OkBody>> {
    guard_post(cx)?;
    blocking(move || vpn_core::hosts::delete_host(&input.id))
        .await?;
    Ok(Json(OkBody { ok: true }))
}

// NOTE: `/api/save_server`, `/api/delete_server` and `/api/check_ssh` live in
// the `server` slice (`src/server.rs`) with the original Tauri request shapes
// (flat camelCase). The overview page calls those; this module owns the host
// records, SSH keys/settings and `add_ssh_key` only. Single registration per
// path is required — Topcoat panics on duplicates.

#[route(GET "/api/list_hosts")]
async fn api_list_hosts(cx: &Cx) -> Result<Json<Vec<vpn_core::hosts::Host>>> {
    guard_host(cx)?;
    blocking(vpn_core::hosts::list_hosts).await.map(Json)
}

// ---------------------------------------------------------------------------
// SSH keys + app settings API
// ---------------------------------------------------------------------------

#[route(GET "/api/list_ssh_keys")]
async fn api_list_ssh_keys(cx: &Cx) -> Result<Json<Vec<vpn_core::SshKeyInfo>>> {
    guard_host(cx)?;
    Ok(Json(vpn_core::list_ssh_keys()))
}

#[route(GET "/api/list_orphan_ssh_pubs")]
async fn api_list_orphan_ssh_pubs(cx: &Cx) -> Result<Json<Vec<String>>> {
    guard_host(cx)?;
    Ok(Json(vpn_core::list_orphan_ssh_pubs()))
}

#[derive(Serialize)]
struct DefaultKey {
    key: Option<String>,
}

#[route(GET "/api/get_default_ssh_key")]
async fn api_get_default_ssh_key(cx: &Cx) -> Result<Json<DefaultKey>> {
    guard_host(cx)?;
    blocking(vpn_core::get_default_ssh_key)
        .await
        .map(|key| Json(DefaultKey { key }))
}

#[derive(Deserialize)]
struct SetDefaultKey {
    key: Option<String>,
}

#[route(POST "/api/set_default_ssh_key")]
async fn api_set_default_ssh_key(cx: &Cx, Json(input): Json<SetDefaultKey>) -> Result<Json<OkBody>> {
    guard_post(cx)?;
    blocking(move || vpn_core::set_default_ssh_key(input.key.as_deref())).await?;
    Ok(Json(OkBody { ok: true }))
}

#[derive(Deserialize)]
struct EnsureKey {
    key: Option<String>,
}

#[route(POST "/api/ensure_ssh_key")]
async fn api_ensure_ssh_key(cx: &Cx, Json(input): Json<EnsureKey>) -> Result<Json<vpn_core::SshKeyInfo>> {
    guard_post(cx)?;
    blocking(move || vpn_core::ensure_ssh_key(input.key.as_deref()))
        .await
        .map(Json)
}

#[derive(Serialize)]
struct MessageBody {
    message: String,
}

#[derive(Deserialize)]
struct AddSshKey {
    target: String,
    password: String,
    ssh_key: Option<String>,
}

#[route(POST "/api/add_ssh_key")]
async fn api_add_ssh_key(cx: &Cx, Json(input): Json<AddSshKey>) -> Result<Json<MessageBody>> {
    guard_post(cx)?;
    blocking(move || {
        crate::ssh::add_ssh_key_blocking(&input.target, &input.password, input.ssh_key.as_deref())
    })
    .await
    .map(|message| Json(MessageBody { message }))
}

// ---------------------------------------------------------------------------
// Tests (security envelope; slices test their own handlers)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_foreign_host_even_with_session() {
        for good in [
            "localhost",
            "localhost:3000",
            "127.0.0.1:3000",
            "127.0.0.2:3000",
            "[::1]:3000",
            "::1",
        ] {
            assert!(host_ok(good), "{good} must be accepted");
        }
        for bad in ["", "evil.com", "evil.com:443", "example.com:3000", "127.0.0.1.evil.com"] {
            assert!(!host_ok(bad), "{bad} must be rejected");
        }
    }

    #[test]
    fn post_needs_matching_csrf_header() {
        use topcoat::router::{HeaderMap, HeaderValue};
        let empty = HeaderMap::new();
        assert!(!csrf_ok(&empty));
        let mut forged = HeaderMap::new();
        forged.insert(
            "x-csrf-token",
            HeaderValue::from_static("forged"),
        );
        assert!(!csrf_ok(&forged));
        let mut valid = HeaderMap::new();
        valid.insert(
            "x-csrf-token",
            HeaderValue::from_str(csrf_token()).unwrap(),
        );
        assert!(csrf_ok(&valid));
        // Topcoat's default OriginPolicy (kept, never relaxed) rejects
        // cross-origin mutations before handlers run, so a foreign Origin
        // never reaches the token check.
    }
}
