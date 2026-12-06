//! 3x-ui install wizard: install → inbound → client.
//!
//! Mirrors the Tauri flow (`ui/admin-gpui.js` `wizardSteps` + `install.rs` +
//! wizard commands in `src-tauri/src/mac.rs`): a `/wizard?host=<host_id>` page
//! with three steps, Topcoat signals for step/field state, `#[shard]` views
//! for the install log / inbound list / client QR, and `#[procedure]`s for the
//! mutations. The JSON API under `/api/<tauri-invoke-name>` mirrors the
//! `invoke('...')` names 1:1 so non-Topcoat clients keep working.
//!
//! # Scaffold contract: discover-only (`src/app.rs`, `src/main.rs`)
//!
//! Mount with a `mod wizard;` line in `src/main.rs` — nothing else. Every
//! handler below uses an explicit absolute path (`#[page("/wizard")]`,
//! `#[route(POST "/api/...")]`) and is inventory-visible, so the scaffold's
//! `.discover()` in `app::router()` collects it automatically. Never also
//! pass this module to a `routes()`-style builder: double registration
//! panics in `RouterBuilder::build()`. There is deliberately no
//! `pub fn routes()` here.
//!
//! * The shared `InstallState` is a process-global singleton (same semantics
//!   as `install.rs` in the Tauri app), so no `.with(...)` registration is
//!   needed for discovery.
//! * Every `POST /api/*` calls `crate::app::guard_post(cx)` first and every
//!   `GET /api/*` calls `crate::app::guard_host(cx)` first (loopback Host +
//!   CSRF token, 403 otherwise). This module adds no CORS-permissive or
//!   `OriginPolicy`-relaxing layers; Topcoat's default `OriginPolicy` still
//!   protects the procedure/shard endpoints (their URLs are outside
//!   `/api/*`, so the scaffold envelope's CSRF check does not apply to the
//!   Topcoat runtime calls the page makes).
//! * The layout must include `topcoat::runtime::script()` (procedures/shards)
//!   and the router needs `RuntimeLayer` (already in the shared contract).
//!
//! # Wizard state
//!
//! The Tauri app kept wizard flow in per-window JS variables. Here the
//! browser keeps step/field signals while the server keeps the install
//! progress in the global `InstallState` (same singleton semantics as
//! `install.rs`). Procedures assemble the panel server-side from the raw
//! field signals with fallback to the install result (`resolve_panel`),
//! because install outputs (URL, token) only exist on the server.

use std::io::BufRead;
use std::sync::{Arc, Mutex};

// `Future` is referenced by `#[page]`/`#[shard]`/`#[procedure]` expansions
// (pre-2024 edition needs the import in every macro-using module).
use std::future::Future;

use topcoat::{
    context::Cx,
    dev,
    router::{content::Json, error::bad_request, page, query_params, route},
    runtime::{self, connected, procedure, shard, signal, Event, Signal},
    view::{emit, live, view, Unescaped, View},
    Error, Result,
};

use crate::app::{csrf_token, ADMIN_CSS};

// ---------------------------------------------------------------------------
// Install progress state (ported from `src-tauri/src/install.rs`, no tauri).
// ---------------------------------------------------------------------------

#[derive(Default, Clone, serde::Serialize)]
pub struct Progress {
    running: bool,
    finished: bool,
    success: bool,
    log: Vec<String>,
    url: Option<String>,
    username: Option<String>,
    password: Option<String>,
    token: Option<String>,
    /// The panel was bound to 127.0.0.1 after install: reachable only through the SSH tunnel.
    local_only: bool,
    /// File name (in `~/.ssh`) of the key the server was set up with.
    ssh_key: Option<String>,
    /// Panel assembled at staging time for the later wizard steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    panel: Option<vpn_core::Panel>,
}

#[derive(Clone, Default)]
pub struct InstallState(Arc<Mutex<Progress>>);

static INSTALL_STATE: std::sync::LazyLock<InstallState> =
    std::sync::LazyLock::new(InstallState::default);

/// Process-global install progress (Tauri `install.rs` singleton semantics).
/// Takes `cx` for call-site uniformity; the router context is not used so
/// discovery needs no `.with(...)` registration.
fn install_state(_cx: &Cx) -> InstallState {
    INSTALL_STATE.clone()
}

/// Temporary SSH_ASKPASS helper: prints the password from the child's environment, never stores it.
struct Askpass(std::path::PathBuf);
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
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&path)
            .map_err(|_| "Не удалось подготовить вход по паролю")?;
        file.write_all(b"#!/bin/sh\nprintf '%s\\n' \"$VPN_SSH_PASSWORD\"\n")
            .map_err(|_| "Не удалось подготовить вход по паролю")?;
        Ok(Askpass(path))
    }
}
impl Drop for Askpass {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        if let Some(dir) = self.0.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

fn valid_password(password: &str) -> bool {
    !password.is_empty()
        && password.len() <= 256
        && !password
            .chars()
            .any(|c| c == '\0' || c == '\n' || c == '\r')
}

/// ssh command for `target`. Key login requires a previously verified host key.
/// Password login uses `accept-new`: the user typed the password for exactly this host (TOFU);
/// a *changed* key still fails on every later connection.
fn ssh_command(
    password: Option<&str>,
    askpass: Option<&Askpass>,
    port: Option<u16>,
    key: Option<&str>,
) -> std::process::Command {
    let mut ssh = std::process::Command::new("/usr/bin/ssh");
    ssh.args(["-T", "-o", "ConnectTimeout=10"]);
    if let Some(port) = port {
        ssh.args(["-p", &port.to_string()]);
    }
    match (password, askpass) {
        (Some(password), Some(askpass)) => {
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
            .env("SSH_ASKPASS", &askpass.0)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("DISPLAY", "vpnclient:0")
            .env("VPN_SSH_PASSWORD", password);
        }
        _ => {
            // The key was validated before the installation started; a failure here would only mean it vanished since.
            let _ = vpn_core::apply_ssh_key(&mut ssh, key);
            ssh.args(["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes"]);
        }
    }
    ssh
}

/// Remote script: make 3x-ui listen on 127.0.0.1 only, restart it and confirm the setting.
/// Exit codes: 45 x-ui missing, 46 setting failed, 47 restart failed, 48 not confirmed.
const BIND_LOCAL_SCRIPT: &str = "f=/usr/local/x-ui/x-ui; [ -x \"$f\" ] || exit 45; \"$f\" setting -listenIP 127.0.0.1 >/dev/null 2>&1 || exit 46; (systemctl restart x-ui || rc-service x-ui restart || x-ui restart) >/dev/null 2>&1 || exit 47; sleep 2; \"$f\" setting -getListen true 2>&1 | grep -q 'listenIP: 127.0.0.1' || exit 48";
fn bind_local_message(code: Option<i32>) -> &'static str {
    match code {
        Some(0) => "✓ Панель закрыта от интернета: слушает только 127.0.0.1, приложение управляет ею через SSH-туннель.",
        Some(45) => "Панель осталась открытой: не найден /usr/local/x-ui/x-ui. Закройте её вручную: x-ui setting -listenIP 127.0.0.1.",
        Some(46) => "Панель осталась открытой: не удалось выставить listenIP 127.0.0.1. Закройте её вручную: x-ui setting -listenIP 127.0.0.1.",
        Some(47) => "Адрес прослушивания изменён, но панель не перезапустилась: выполните на сервере systemctl restart x-ui.",
        Some(48) => "Не удалось подтвердить, что панель слушает только 127.0.0.1; проверьте: x-ui setting -getListen true.",
        _ => "Не удалось закрыть панель от интернета (ошибка SSH). Закройте её вручную: x-ui setting -listenIP 127.0.0.1.",
    }
}

/// The same panel URL addressed through the tunnel (`http://127.0.0.1:port/...`); only plain-HTTP panels are tunnelled.
fn tunnel_url(url: &str) -> Option<String> {
    let mut parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() != "http" {
        return None;
    }
    parsed.set_host(Some("127.0.0.1")).ok()?;
    Some(parsed.to_string())
}

/// The key to authorize on the server (file name, public key line): the chosen one, else the app-wide default key,
/// else the first usable default pair.
fn key_to_install(key: Option<&str>) -> Option<(String, String)> {
    if let Some(name) = key {
        return vpn_core::ssh_public_key_line(name)
            .ok()
            .map(|line| (name.to_owned(), line));
    }
    if let Some(name) = vpn_core::default_ssh_key() {
        if let Ok(line) = vpn_core::ssh_public_key_line(&name) {
            return Some((name, line));
        }
    }
    let home = std::env::var_os("HOME")?;
    default_key_pair_in(&std::path::PathBuf::from(home).join(".ssh"))
}

/// First default key (app key, ed25519, rsa) that has both halves; a lone `.pub` is skipped because it could not log in later.
fn default_key_pair_in(ssh_dir: &std::path::Path) -> Option<(String, String)> {
    for name in [vpn_core::APP_SSH_KEY, "id_ed25519", "id_rsa"] {
        if !ssh_dir.join(name).is_file() {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(ssh_dir.join(format!("{name}.pub"))) {
            let line = text.lines().next().unwrap_or("").trim().to_owned();
            if (line.starts_with("ssh-ed25519 ")
                || line.starts_with("ssh-rsa ")
                || line.starts_with("ecdsa-sha2-"))
                && line.len() < 2048
                && !line.contains(['\'', '"', '\\', '`', '$'])
            {
                return Some((name.to_owned(), line));
            }
        }
    }
    None
}

fn strip_ansi(s: &str) -> String {
    let mut output = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
        } else if !c.is_control() || c == '\t' {
            output.push(c);
        }
    }
    output
}

fn field<'a>(line: &'a str, label: &str) -> Option<&'a str> {
    let (key, value) = line.split_once(':')?;
    if key.trim().eq_ignore_ascii_case(label) {
        Some(value.trim())
    } else {
        None
    }
}

fn merge_install_result(progress: &mut Progress, contents: &str) {
    let mut port = None;
    let mut base_path = None;
    for line in contents.lines() {
        let Some((key, raw)) = line.split_once('=') else {
            continue;
        };
        let raw = raw.trim();
        let value = if raw.len() >= 2
            && ((raw.starts_with('"') && raw.ends_with('"'))
                || (raw.starts_with('\'') && raw.ends_with('\'')))
        {
            &raw[1..raw.len() - 1]
        } else {
            raw
        };
        if value.is_empty() && key.trim() != "XUI_WEB_BASE_PATH" {
            continue;
        }
        match key.trim() {
            "XUI_USERNAME" if progress.username.is_none() => {
                progress.username = Some(value.to_owned())
            }
            "XUI_PASSWORD" if progress.password.is_none() => {
                progress.password = Some(value.to_owned())
            }
            "XUI_API_TOKEN" if progress.token.is_none() => progress.token = Some(value.to_owned()),
            "XUI_ACCESS_URL" if progress.url.is_none() => {
                if let Ok(url) = url::Url::parse(value) {
                    if ["http", "https"].contains(&url.scheme())
                        && url.host_str().is_some()
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.query().is_none()
                        && url.fragment().is_none()
                    {
                        progress.url = Some(url.to_string());
                    }
                }
            }
            "XUI_PANEL_PORT" => port = value.parse::<u16>().ok().filter(|p| *p > 0),
            "XUI_WEB_BASE_PATH" => base_path = Some(value.to_owned()),
            _ => {}
        }
    }
    if progress.url.is_none() {
        if let (Some(port), Some(path)) = (port, base_path) {
            let path = path.trim_matches('/');
            if !path.contains(['?', '#', '\r', '\n']) {
                let candidate = if path.is_empty() {
                    format!("http://127.0.0.1:{port}/")
                } else {
                    format!("http://127.0.0.1:{port}/{path}/")
                };
                if let Ok(url) = url::Url::parse(&candidate) {
                    progress.url = Some(url.to_string());
                }
            }
        }
    }
}

// Preserve the server's output, while keeping credentials out of the visible log.
fn consume(progress: &mut Progress, raw: &str, ssh_password: Option<&str>) {
    let line = strip_ansi(raw);
    let trimmed = line.trim();
    let mut display = line.clone();
    for (label, slot) in [
        ("Username", &mut progress.username),
        ("Password", &mut progress.password),
        ("API Token", &mut progress.token),
    ] {
        if let Some(value) = field(trimmed, label) {
            if !value.is_empty() {
                *slot = Some(value.to_owned());
            }
            if label != "Username" && !value.is_empty() {
                display = display.replace(value, "[скрыто]");
            }
        }
    }
    if let Some(value) = field(trimmed, "Access URL") {
        if let Ok(url) = url::Url::parse(value) {
            if ["https", "http"].contains(&url.scheme())
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
            {
                progress.url = Some(url.to_string());
            }
        }
    }
    for secret in [
        ssh_password,
        progress.password.as_deref(),
        progress.token.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    {
        display = display.replace(secret, "[скрыто]");
    }
    progress.log.push(display);
}

fn read_output<R: std::io::Read>(reader: R, state: &InstallState, password: Option<&str>) {
    for line in std::io::BufReader::new(reader).split(b'\n') {
        match line {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                if let Ok(mut p) = state.0.lock() {
                    consume(&mut p, &text, password);
                }
            }
            Err(_) => break,
        }
    }
}

/// Long SSH install worker: mirrors `install_panel` in `install.rs` exactly
/// (official 3x-ui installer, `key_to_install` authorized_keys append,
/// bind-local close logic), but writes into this crate's `InstallState`.
fn spawn_install(
    state: InstallState,
    target: String,
    password: Option<String>,
    install_key: bool,
    ssh_key: Option<String>,
) {
    use std::io::Write as _;
    tokio::task::spawn_blocking(move || {
        let (dest, ssh_port) = vpn_core::split_ssh_target(&target);
        let askpass = match password.as_deref().map(|_| Askpass::create()).transpose() {
            Ok(a) => a,
            Err(e) => {
                if let Ok(mut p) = state.0.lock() {
                    p.running = false;
                    p.finished = true;
                    p.log.push(e);
                }
                return;
            }
        };
        let child = ssh_command(
            password.as_deref(),
            askpass.as_ref(),
            ssh_port,
            ssh_key.as_deref(),
        )
        .args([
            "--",
            dest,
            "bash -c 'set -o pipefail; curl -fsSL https://raw.githubusercontent.com/mhsanaei/3x-ui/master/install.sh | XUI_NONINTERACTIVE=1 bash' 2>&1",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn();
        match child {
            Ok(mut child) => {
                let stderr = child.stderr.take().unwrap();
                std::thread::scope(|scope| {
                    scope.spawn(|| read_output(stderr, &state, password.as_deref()));
                    read_output(child.stdout.take().unwrap(), &state, password.as_deref());
                });
                let status = child.wait();
                let needs_result = status.as_ref().is_ok_and(|s| s.success())
                    && state
                        .0
                        .lock()
                        .map(|p| {
                            p.username.is_none()
                                || p.password.is_none()
                                || p.token.is_none()
                                || p.url.is_none()
                        })
                        .unwrap_or(false);
                if needs_result {
                    let result = ssh_command(
                        password.as_deref(),
                        askpass.as_ref(),
                        ssh_port,
                        ssh_key.as_deref(),
                    )
                    .args([
                        "--",
                        dest,
                        "if [ -f /etc/x-ui/install-result.env ]; then cat /etc/x-ui/install-result.env; else exit 44; fi",
                    ])
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output();
                    if let Ok(mut p) = state.0.lock() {
                        match result {
                            Ok(output) if output.status.success() => {
                                merge_install_result(&mut p, &String::from_utf8_lossy(&output.stdout))
                            }
                            Ok(output) if output.status.code() == Some(44) => p.log.push(
                                "Файл результата установки /etc/x-ui/install-result.env не найден на сервере.".into(),
                            ),
                            _ => p.log.push(
                                "Не удалось прочитать файл результата установки по SSH.".into(),
                            ),
                        }
                    }
                }
                // The key the panel will later be reached with: the chosen one, or the default pair that was just authorized.
                let mut used_key = ssh_key.clone();
                if install_key && status.as_ref().is_ok_and(|s| s.success()) {
                    let message = match key_to_install(ssh_key.as_deref()) {
                        None => "Подходящий публичный SSH-ключ не найден в ~/.ssh: добавьте ключ на сервер вручную, иначе управление панелью будет недоступно.".to_owned(),
                        Some((key_name, key)) => {
                            let script = "umask 077; mkdir -p ~/.ssh; touch ~/.ssh/authorized_keys; IFS= read -r k; grep -qxF \"$k\" ~/.ssh/authorized_keys || printf '%s\\n' \"$k\" >> ~/.ssh/authorized_keys";
                            let spawned = ssh_command(
                                password.as_deref(),
                                askpass.as_ref(),
                                ssh_port,
                                ssh_key.as_deref(),
                            )
                            .args(["--", dest, script])
                            .stdin(std::process::Stdio::piped())
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .spawn();
                            match spawned {
                                Ok(mut child) => {
                                    if let Some(mut stdin) = child.stdin.take() {
                                        let _ = writeln!(stdin, "{key}");
                                    }
                                    if child.wait().is_ok_and(|s| s.success()) {
                                        used_key = Some(key_name);
                                        if ssh_key.is_some() {
                                            "Выбранный публичный SSH-ключ добавлен на сервер."
                                        } else {
                                            "Ваш публичный SSH-ключ добавлен на сервер."
                                        }
                                        .to_owned()
                                    } else {
                                        "Не удалось добавить SSH-ключ на сервер: управление панелью по SSH-туннелю может не работать.".to_owned()
                                    }
                                }
                                Err(_) => "Не удалось запустить системный SSH для добавления ключа.".to_owned(),
                            }
                        }
                    };
                    if let Ok(mut p) = state.0.lock() {
                        p.log.push(message);
                    }
                }
                // Close the panel to the internet, but only if the tunnel will work: it needs key authentication.
                if status.as_ref().is_ok_and(|s| s.success()) {
                    let plain_http = state
                        .0
                        .lock()
                        .ok()
                        .and_then(|p| p.url.clone())
                        .and_then(|u| tunnel_url(&u))
                        .is_some();
                    if plain_http {
                        let key_works = ssh_command(None, None, ssh_port, ssh_key.as_deref())
                            .args(["--", dest, "true"])
                            .stdin(std::process::Stdio::null())
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .status()
                            .is_ok_and(|s| s.success());
                        if !key_works {
                            if let Ok(mut p) = state.0.lock() {
                                p.log.push("Панель оставлена доступной из интернета: вход по SSH-ключу не настроен, без него приложение не сможет управлять закрытой панелью. Добавьте ключ и закройте панель: x-ui setting -listenIP 127.0.0.1.".into());
                            }
                        } else {
                            let result = ssh_command(None, None, ssh_port, ssh_key.as_deref())
                                .args(["--", dest, BIND_LOCAL_SCRIPT])
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .status();
                            let code = result.as_ref().ok().and_then(|s| s.code());
                            if let Ok(mut p) = state.0.lock() {
                                p.log.push(bind_local_message(code).into());
                                if code == Some(0) {
                                    p.local_only = true;
                                    if let Some(url) = p.url.as_deref().and_then(tunnel_url) {
                                        p.url = Some(url);
                                    }
                                }
                            }
                        }
                    }
                }
                if let Ok(mut p) = state.0.lock() {
                    p.running = false;
                    p.finished = true;
                    p.success = status.as_ref().map(|s| s.success()).unwrap_or(false);
                    if p.success {
                        p.ssh_key = used_key;
                    }
                    let message = match status {
                        Ok(s) if s.success() => "Установка завершена.".to_owned(),
                        Ok(s) => format!(
                            "Установка завершилась с ошибкой: код {}.",
                            s.code()
                                .map(|c| c.to_string())
                                .unwrap_or_else(|| "нет".into())
                        ),
                        Err(_) => "Не удалось получить результат установки.".into(),
                    };
                    p.log.push(message);
                }
            }
            Err(_) => {
                if let Ok(mut p) = state.0.lock() {
                    p.running = false;
                    p.finished = true;
                    p.log.push("Не удалось запустить системный SSH.".into());
                }
            }
        }
    });
}

// ---------------------------------------------------------------------------
// JSON API: mirrors the Tauri `invoke('...')` names 1:1.
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallPanelBody {
    target: String,
    password: Option<String>,
    install_key: Option<bool>,
    ssh_key: Option<String>,
}

fn check_install_args(
    target: &str,
    password: &Option<String>,
    ssh_key: &Option<String>,
) -> Result<(), String> {
    if !target.starts_with("root@") || !vpn_core::valid_ssh_target(target) {
        return Err("Укажите SSH-цель в формате root@хост или root@хост:порт".into());
    }
    if let Some(p) = password {
        if !valid_password(p) {
            return Err(
                "Пароль не должен быть пустым, длиннее 256 символов или содержать переводы строк"
                    .into(),
            );
        }
    }
    if let Some(name) = ssh_key
        .as_ref()
        .filter(|n| n.as_str() != vpn_core::SYSTEM_SSH_KEY)
    {
        vpn_core::resolve_ssh_key(name)?;
    }
    Ok(())
}

#[route(POST "/api/install_panel")]
async fn install_panel(
    cx: &Cx,
    Json(input): Json<InstallPanelBody>,
) -> Result<Json<serde_json::Value>> {
    crate::app::guard_post(cx)?;
    let password = input.password.filter(|p| !p.is_empty());
    let ssh_key = input.ssh_key.filter(|k| !k.is_empty());
    check_install_args(&input.target, &password, &ssh_key).map_err(bad_request)?;
    let install_key = password.is_some() && input.install_key.unwrap_or(false);
    let state = install_state(cx);
    {
        let mut p = state
            .0
            .lock()
            .map_err(|_| Error::msg("Состояние установки недоступно"))?;
        if p.running {
            return Err(bad_request("Установка уже выполняется").into());
        }
        *p = Progress {
            running: true,
            log: vec!["Подключаемся по SSH и запускаем официальный установщик 3x-ui…".into()],
            ..Progress::default()
        };
    }
    spawn_install(state, input.target, password, install_key, ssh_key);
    Ok(Json(serde_json::json!({"started": true})))
}

#[route(GET "/api/install_progress")]
async fn install_progress(cx: &Cx) -> Result<Json<Progress>> {
    let state = install_state(cx);
    crate::app::guard_host(cx)?;
    let progress = state
        .0
        .lock()
        .map(|p| p.clone())
        .map_err(|_| Error::msg("Состояние установки недоступно"))?;
    Ok(Json(progress))
}

#[route(POST "/api/clear_install")]
async fn clear_install(cx: &Cx) -> Result<Json<serde_json::Value>> {
    let state = install_state(cx);
    crate::app::guard_post(cx)?;
    let mut p = state
        .0
        .lock()
        .map_err(|_| Error::msg("Состояние установки недоступно"))?;
    if p.running {
        return Err(bad_request("Установка ещё выполняется").into());
    }
    *p = Progress::default();
    Ok(Json(serde_json::json!({"cleared": true})))
}

#[route(POST "/api/new_wizard_id")]
async fn new_wizard_id(cx: &Cx) -> Result<Json<serde_json::Value>> {
    crate::app::guard_post(cx)?;
    let id = vpn_core::new_wizard_id().map_err(bad_request)?;
    Ok(Json(serde_json::json!({"id": id})))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StageTokenBody {
    wizard_id: String,
    token: String,
}

#[route(POST "/api/stage_wizard_token")]
async fn stage_wizard_token(
    cx: &Cx,
    Json(input): Json<StageTokenBody>,
) -> Result<Json<serde_json::Value>> {
    crate::app::guard_post(cx)?;
    vpn_core::stage_wizard_token(&input.wizard_id, &input.token).map_err(bad_request)?;
    Ok(Json(serde_json::json!({"staged": true})))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct WizardIdBody {
    wizard_id: String,
}

#[route(POST "/api/clear_wizard_token")]
async fn clear_wizard_token(
    cx: &Cx,
    Json(input): Json<WizardIdBody>,
) -> Result<Json<serde_json::Value>> {
    crate::app::guard_post(cx)?;
    vpn_core::clear_wizard_token(&input.wizard_id).map_err(bad_request)?;
    Ok(Json(serde_json::json!({"cleared": true})))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveServerBody {
    wizard_id: String,
    panel: vpn_core::Panel,
    country: Option<String>,
}

#[route(POST "/api/save_wizard_server")]
async fn save_wizard_server(
    cx: &Cx,
    Json(input): Json<SaveServerBody>,
) -> Result<Json<vpn_core::Server>> {
    crate::app::guard_post(cx)?;
    let server = vpn_core::save_wizard_server(&input.wizard_id, input.panel, input.country)
        .map_err(bad_request)?;
    Ok(Json(server))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PanelBody {
    wizard_id: String,
    panel: vpn_core::Panel,
}

#[route(POST "/api/list_wizard_inbounds")]
async fn list_wizard_inbounds(
    cx: &Cx,
    Json(input): Json<PanelBody>,
) -> Result<Json<serde_json::Value>> {
    crate::app::guard_post(cx)?;
    let inbounds = tokio::task::spawn_blocking(move || {
        vpn_core::list_wizard_inbounds(&input.wizard_id, &input.panel)
    })
    .await
    .map_err(|e| Error::msg(e.to_string()))?
    .map_err(bad_request)?;
    Ok(Json(inbounds))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateInboundBody {
    wizard_id: String,
    panel: vpn_core::Panel,
    target: String,
    template_id: String,
    params: vpn_core::InboundParams,
}

#[route(POST "/api/create_wizard_inbound")]
async fn create_wizard_inbound(
    cx: &Cx,
    Json(input): Json<CreateInboundBody>,
) -> Result<Json<serde_json::Value>> {
    crate::app::guard_post(cx)?;
    let id = tokio::task::spawn_blocking(move || {
        vpn_core::create_wizard_inbound(
            &input.wizard_id,
            &input.panel,
            &input.target,
            &input.template_id,
            &input.params,
        )
    })
    .await
    .map_err(|e| Error::msg(e.to_string()))?
    .map_err(bad_request)?;
    Ok(Json(serde_json::json!({"inbound_id": id})))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateClientBody {
    wizard_id: String,
    panel: vpn_core::Panel,
    inbound_id: u64,
    email: String,
}

#[route(POST "/api/create_wizard_client")]
async fn create_wizard_client(
    cx: &Cx,
    Json(input): Json<CreateClientBody>,
) -> Result<Json<serde_json::Value>> {
    crate::app::guard_post(cx)?;
    let CreateClientBody {
        wizard_id,
        panel,
        inbound_id,
        email,
    } = input;
    let message = tokio::task::spawn_blocking(move || {
        vpn_core::create_wizard_client(&wizard_id, &panel, inbound_id, &email)?;
        Ok::<_, String>(format!("Клиент {email} создан."))
    })
    .await
    .map_err(|e| Error::msg(e.to_string()))?
    .map_err(bad_request)?;
    Ok(Json(serde_json::json!({"message": message})))
}

#[query_params(error = bad_request)]
struct WizardQrQuery {
    #[serde(rename = "wizardId")]
    wizard_id: String,
    #[serde(rename = "inboundId")]
    inbound_id: u64,
    email: String,
    name: String,
    url: String,
    #[serde(rename = "sshTarget", default)]
    ssh_target: Option<String>,
    #[serde(rename = "panelHost", default)]
    panel_host: Option<String>,
    #[serde(rename = "sshKey", default)]
    ssh_key: Option<String>,
}

#[route(GET "/api/wizard_client_qr")]
async fn wizard_client_qr(cx: &Cx) -> Result<Json<serde_json::Value>> {
    crate::app::guard_host(cx)?;
    let query = query_params::<WizardQrQuery>(cx)?;
    let panel = vpn_core::Panel {
        name: query.name.clone(),
        url: query.url.clone(),
        ssh_target: query.ssh_target.clone(),
        panel_host: query.panel_host.clone(),
        ssh_key: query.ssh_key.clone(),
    };
    let link = vpn_core::wizard_client_share_link(
        &query.wizard_id,
        &panel,
        query.inbound_id,
        &query.email,
    )
    .map_err(bad_request)?;
    let code = qrcode::QrCode::new(link.as_bytes()).map_err(|e| Error::msg(e.to_string()))?;
    let size = code.width();
    let pixels: Vec<bool> = code
        .to_colors()
        .iter()
        .map(|c| *c == qrcode::Color::Dark)
        .collect();
    Ok(Json(
        serde_json::json!({"link": link, "size": size, "pixels": pixels}),
    ))
}

// ---------------------------------------------------------------------------
// Wizard flow: procedures assemble the panel server-side.
// ---------------------------------------------------------------------------

/// Assembles the panel from the raw field signals, falling back to the
/// install result for the URL the page cannot know (the installer reports it
/// only to the server). Mirrors `wizardPanel()` + install-result prefill.
fn resolve_panel(
    state: &InstallState,
    name: &str,
    url_input: &str,
    ssh_target: &str,
    ssh_key: &str,
) -> Result<vpn_core::Panel, String> {
    let progress = state
        .0
        .lock()
        .map(|p| p.clone())
        .map_err(|_| "Состояние установки недоступно".to_owned())?;
    let url = if url_input.trim().is_empty() {
        progress
            .url
            .clone()
            .filter(|u| !u.is_empty())
            .ok_or_else(|| {
                "Адрес панели неизвестен: дождитесь конца установки или введите адрес вручную"
                    .to_owned()
            })?
    } else {
        url_input.trim().to_owned()
    };
    let panel = vpn_core::Panel {
        name: name.trim().to_owned(),
        url,
        ssh_target: Some(ssh_target.trim().to_owned()).filter(|s| !s.is_empty()),
        panel_host: None,
        ssh_key: Some(ssh_key.trim().to_owned()).filter(|s| !s.is_empty()),
    };
    vpn_core::validate_panel(&panel)?;
    Ok(panel)
}

fn resolve_token(state: &InstallState, token_input: &str) -> Result<String, String> {
    if token_input.trim().is_empty() {
        state
            .0
            .lock()
            .map_err(|_| "Состояние установки недоступно".to_owned())?
            .token
            .clone()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                "API-токен неизвестен: дождитесь конца установки или вставьте токен вручную"
                    .to_owned()
            })
    } else {
        Ok(token_input.trim().to_owned())
    }
}

/// Starts the install thread. Returns `"ok"` or a Russian error message.
#[procedure]
async fn wiz_start_install(
    cx: &Cx,
    target: String,
    auth: String,
    password: String,
    install_key: bool,
    ssh_key: String,
) -> Result<String> {
    let password = (auth == "password")
        .then(|| password)
        .filter(|p| !p.is_empty());
    if !target.starts_with("root@") || !vpn_core::valid_ssh_target(&target) {
        return Ok("Укажите SSH-цель в формате root@хост или root@хост:порт".into());
    }
    let ssh_key = ssh_key.trim().to_owned();
    let ssh_key = if ssh_key.is_empty() {
        None
    } else {
        Some(ssh_key)
    };
    if let Some(p) = &password {
        if !valid_password(p) {
            return Ok(
                "Пароль не должен быть пустым, длиннее 256 символов или содержать переводы строк"
                    .into(),
            );
        }
    }
    if let Some(name) = ssh_key
        .as_deref()
        .filter(|n| *n != vpn_core::SYSTEM_SSH_KEY)
    {
        if let Err(e) = vpn_core::resolve_ssh_key(name) {
            return Ok(e);
        }
    }
    let install_key = password.is_some() && install_key;
    let state = install_state(cx);
    {
        let mut p = state
            .0
            .lock()
            .map_err(|_| Error::msg("Состояние установки недоступно"))?;
        if p.running {
            return Ok("Установка уже выполняется".into());
        }
        *p = Progress {
            running: true,
            log: vec!["Подключаемся по SSH и запускаем официальный установщик 3x-ui…".into()],
            ..Progress::default()
        };
    }
    spawn_install(state, target, password, install_key, ssh_key);
    Ok("ok".into())
}

/// Reports the install thread state for the "Готово" check.
#[procedure]
async fn wiz_finished(cx: &Cx) -> Result<String> {
    let state = install_state(cx);
    let p = state
        .0
        .lock()
        .map_err(|_| Error::msg("Состояние установки недоступно"))?;
    if !p.finished {
        return Ok(if p.running { "ok-running" } else { "ok-idle" }.into());
    }
    if !p.success {
        return Ok("Установка не завершилась успешно. Подробности в журнале.".into());
    }
    Ok("ok-done".into())
}

/// Installed panel URL / API token for the step-0 inputs (one procedure per
/// field keeps the browser side to plain `String` signals, no parsing).
/// Empty until the installer reports the values.
#[procedure]
async fn wiz_panel_url(cx: &Cx) -> Result<String> {
    crate::app::guard_host(cx)?;
    install_state(cx)
        .0
        .lock()
        .map(|p| p.url.clone().unwrap_or_default())
        .map_err(|_| Error::msg("Состояние установки недоступно"))
}

#[procedure]
async fn wiz_panel_token(cx: &Cx) -> Result<String> {
    crate::app::guard_host(cx)?;
    install_state(cx)
        .0
        .lock()
        .map(|p| p.token.clone().unwrap_or_default())
        .map_err(|_| Error::msg("Состояние установки недоступно"))
}
/// Default SNI for the inbound step, mirroring `defaultSni` in `ui/admin-gpui.js`:
/// an IPv4 target maps to its dash-joined `sslip.io` name (free wildcard TLS),
/// a hostname maps to itself. Empty when nothing usable can be derived.
#[procedure]
async fn wiz_default_sni(cx: &Cx, target: String) -> Result<String> {
    crate::app::guard_host(cx)?;
    let host = target.rsplit('@').next().unwrap_or("").trim();
    let host = match host.rsplit_once(':') {
        Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    }
    .trim()
    .trim_matches(|c| c == '[' || c == ']');
    let octets: Vec<&str> = host.split('.').collect();
    if octets.len() == 4
        && octets.iter().all(|o| {
            !o.is_empty()
                && o.len() <= 3
                && o.bytes().all(|b| b.is_ascii_digit())
                && o.parse::<u8>().is_ok()
        })
    {
        return Ok(format!("{}.sslip.io", octets.join("-")));
    }
    if !host.is_empty() {
        return Ok(host.to_owned());
    }
    Ok(String::new())
}

/// Stages the panel token and remembers the panel for the later steps.
#[procedure]
async fn wiz_stage(
    cx: &Cx,
    wizard_id: String,
    name: String,
    url_in: String,
    token_in: String,
    target: String,
    key: String,
) -> Result<String> {
    let state = install_state(cx);
    if name.trim().is_empty() {
        return Ok("Укажите название сервера".into());
    }
    if !target.starts_with("root@") || !vpn_core::valid_ssh_target(&target) {
        return Ok("Укажите SSH-цель в формате root@хост или root@хост:порт".into());
    }
    let outcome = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let panel = resolve_panel(&state, &name, &url_in, &target, &key)?;
        let token = resolve_token(&state, &token_in)?;
        vpn_core::stage_wizard_token(&wizard_id, &token)?;
        state
            .0
            .lock()
            .map_err(|_| "Состояние установки недоступно".to_owned())?
            .panel = Some(panel);
        Ok(())
    })
    .await
    .map_err(|e| Error::msg(format!("Сбой подготовки: {e}")))?;
    Ok(outcome.map(|()| "ok".to_owned()).unwrap_or_else(|e| e))
}

/// Template defaults for the inbound form (one procedure per field keeps the
/// browser side to plain `String` signals, no parsing).
#[procedure]
async fn wiz_tpl_remark(cx: &Cx, template_id: String) -> Result<String> {
    let _ = cx;
    Ok(vpn_core::list_inbound_templates()
        .into_iter()
        .find(|t| t.id == template_id)
        .map(|t| t.remark.to_owned())
        .unwrap_or_default())
}

#[procedure]
async fn wiz_tpl_port(cx: &Cx, template_id: String) -> Result<String> {
    let _ = cx;
    Ok(vpn_core::list_inbound_templates()
        .into_iter()
        .find(|t| t.id == template_id)
        .map(|t| t.port.to_string())
        .unwrap_or_default())
}

#[procedure]
async fn wiz_tpl_path(cx: &Cx, template_id: String) -> Result<String> {
    let _ = cx;
    Ok(vpn_core::list_inbound_templates()
        .into_iter()
        .find(|t| t.id == template_id)
        .map(|t| t.path.to_owned())
        .unwrap_or_default())
}

#[procedure]
async fn wiz_create_inbound(
    cx: &Cx,
    wizard_id: String,
    target: String,
    template_id: String,
    remark: String,
    port_in: String,
    sni: String,
    path_in: String,
) -> Result<String> {
    let state = install_state(cx);
    if target.trim().is_empty() || !vpn_core::valid_ssh_target(target.trim()) {
        return Ok("SSH-цель потеряна: вернитесь на шаг 1".into());
    }
    if template_id.trim().is_empty() {
        return Ok("Выберите шаблон inbound-а".into());
    }
    let outcome = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let panel = state
            .0
            .lock()
            .map_err(|_| "Состояние установки недоступно".to_owned())?
            .panel
            .clone()
            .ok_or_else(|| "Сначала завершите шаг установки".to_owned())?;
        let port: u32 = port_in
            .trim()
            .parse()
            .map_err(|_| "Порт должен быть от 1 до 65535".to_owned())?;
        let params = vpn_core::InboundParams {
            remark: remark.trim().to_owned(),
            port,
            server_name: sni.trim().to_owned(),
            path: path_in.trim().to_owned(),
        };
        vpn_core::create_wizard_inbound(&wizard_id, &panel, target.trim(), &template_id, &params)?;
        Ok(())
    })
    .await
    .map_err(|e| Error::msg(format!("Сбой создания inbound-а: {e}")))?;
    Ok(outcome.map(|()| "ok".to_owned()).unwrap_or_else(|e| e))
}

#[procedure]
async fn wiz_create_client(
    cx: &Cx,
    wizard_id: String,
    inbound_in: String,
    email: String,
) -> Result<String> {
    let state = install_state(cx);
    let email = email.trim().to_owned();
    if email.is_empty()
        || email.len() > 128
        || !email
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@._+-".contains(c))
    {
        return Ok("Введите корректное имя клиента".into());
    }
    let Ok(inbound_id) = inbound_in.trim().parse::<u64>() else {
        return Ok("Выберите inbound из списка".into());
    };
    let outcome = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let panel = state
            .0
            .lock()
            .map_err(|_| "Состояние установки недоступно".to_owned())?
            .panel
            .clone()
            .ok_or_else(|| "Сначала завершите шаг установки".to_owned())?;
        vpn_core::create_wizard_client(&wizard_id, &panel, inbound_id, &email)?;
        Ok(())
    })
    .await
    .map_err(|e| Error::msg(format!("Сбой создания клиента: {e}")))?;
    Ok(outcome.map(|()| "ok".to_owned()).unwrap_or_else(|e| e))
}

#[procedure]
async fn wiz_save(
    cx: &Cx,
    wizard_id: String,
    token_in: String,
    country: String,
    warp: bool,
) -> Result<String> {
    let state = install_state(cx);
    let outcome = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let token = resolve_token(&state, &token_in)?;
        let panel = state
            .0
            .lock()
            .map_err(|_| "Состояние установки недоступно".to_owned())?
            .panel
            .clone()
            .ok_or_else(|| "Сначала завершите шаг установки".to_owned())?;
        // Re-stage: the shard reads consumed nothing, but Back/Next cycles
        // must not depend on an earlier staging still being present.
        vpn_core::stage_wizard_token(&wizard_id, &token)?;
        let country = Some(country.trim().to_owned()).filter(|s| !s.is_empty());
        let server = vpn_core::save_wizard_server(&wizard_id, panel, country)?;
        if warp {
            vpn_core::enable_warp_for_server(&server.id)
                .map_err(|e| format!("Сервер сохранён, но WARP не включён: {e}"))?;
        }
        // Warm the local caches so the server pages show the new inbound immediately.
        let _ = vpn_core::refresh_client_profiles(&server.id);
        Ok(server.id)
    })
    .await
    .map_err(|e| Error::msg(format!("Сбой сохранения: {e}")))?;
    Ok(outcome.map(|_| "ok".to_owned()).unwrap_or_else(|e| e))
}

#[procedure]
async fn wiz_clear(cx: &Cx, wizard_id: String) -> Result<String> {
    let _ = vpn_core::clear_wizard_token(&wizard_id);
    let state = install_state(cx);
    if let Ok(mut p) = state.0.lock() {
        if !p.running {
            *p = Progress::default();
        }
    }
    Ok("ok".into())
}

// ---------------------------------------------------------------------------
// Shards: server-rendered regions (fallible reads render as HTML here, so
// the browser side never parses error payloads).
// ---------------------------------------------------------------------------

/// Streams the install log: the HTTP render emits the current log, the
/// connected render re-emits every second until the install finishes.
#[shard]
async fn install_log(cx: &Cx) -> Result<impl View + '_> {
    let state = install_state(cx);
    Ok(view! {
        <div>
            (live! {
                loop {
                    let progress = state.0.lock().map(|p| p.clone()).unwrap_or_default();
                    let token = emit! {
                        if progress.log.is_empty() {
                            <p class="hint">"Журнал появится после запуска установки."</p>
                        } else {
                            <pre class="install-log">(progress.log.join("\n"))</pre>
                        }
                        if progress.finished {
                            if progress.success {
                                <p class="status">"✓ Установка завершена. Переходите далее."</p>
                            } else {
                                <p class="status">"✗ Установка завершилась с ошибкой. Подробности в журнале."</p>
                            }
                        }
                    }?;
                    if !connected(cx) {
                        break Ok(token);
                    }
                    if progress.finished {
                        break Ok(token);
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            })
        </div>
    })
}

/// Existing inbounds for the staged panel. Re-renders when `revision` is
/// bumped (after staging / creating an inbound).
#[shard]
async fn inbound_select(
    cx: &Cx,
    wiz_id: Signal<String>,
    choice: Signal<String>,
    revision: Signal<usize>,
) -> Result<impl View + '_> {
    let _ = revision.get();
    let state = install_state(cx);
    let wizard_id = wiz_id.get();
    let loaded =
        tokio::task::spawn_blocking(move || -> Result<Vec<(u64, String, String, u32)>, String> {
            let panel = state
                .0
                .lock()
                .map_err(|_| "Состояние установки недоступно".to_owned())?
                .panel
                .clone()
                .ok_or_else(|| "Сначала нажмите «Далее» на шаге установки.".to_owned())?;
            let value = vpn_core::list_wizard_inbounds(&wizard_id, &panel)?;
            let mut out = Vec::new();
            for item in value.as_array().ok_or("Некорректный список inbound-ов")?
            {
                out.push((
                    item["id"].as_u64().unwrap_or(0),
                    item["remark"].as_str().unwrap_or("Inbound").to_owned(),
                    item["protocol"].as_str().unwrap_or("").to_owned(),
                    item["port"].as_u64().unwrap_or(0) as u32,
                ));
            }
            Ok(out)
        })
        .await;
    let (items, error): (Vec<(u64, String, String, u32)>, Option<String>) = match loaded {
        Ok(Ok(items)) => (items, None),
        Ok(Err(e)) => (Vec::new(), Some(e)),
        Err(e) => (Vec::new(), Some(format!("Сбой загрузки: {e}"))),
    };
    Ok(view! {
        <div>
            <label>"Inbound"</label>
            <select :value=$(choice.get()) @change=$(|e: Event| choice.set(e.target.value))>
                <option value="new">"Создать новый inbound"</option>
                for item in &items {
                    <option value=(item.0.to_string())>(format!("{} · {} · порт {}", item.1, item.2, item.3))</option>
                }
            </select>
            if error.is_some() {
                <p class="error">(error.clone().unwrap_or_default())</p>
            }
        </div>
    })
}

fn qr_data_url(link: &str) -> Result<String, String> {
    let code = qrcode::QrCode::new(link.as_bytes()).map_err(|e| e.to_string())?;
    let w = code.width();
    let quiet = 4usize;
    let n = w + quiet * 2;
    let mut svg = String::with_capacity(256 + w * w / 8);
    svg.push_str(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox=""#);
    svg.push_str(&format!("0 0 {n} {n}"));
    svg.push_str(r#"" shape-rendering="crispEdges"><rect width=""#);
    svg.push_str(&n.to_string());
    svg.push_str(r#"" height=""#);
    svg.push_str(&n.to_string());
    svg.push_str(r#"" fill="white"/>"#);
    for (i, dark) in code.to_colors().iter().enumerate() {
        if *dark == qrcode::Color::Dark {
            let x = i % w + quiet;
            let y = i / w + quiet;
            svg.push_str(&format!(r#"<rect x="{x}" y="{y}" width="1" height="1"/>"#));
        }
    }
    svg.push_str("</svg>");
    use base64::Engine as _;
    Ok(format!(
        "data:image/svg+xml;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(svg)
    ))
}

/// Client QR for the created client, rendered from the staged panel on the
/// server (no link plumbing through browser signals).
#[shard]
async fn client_qr(
    cx: &Cx,
    wiz_id: Signal<String>,
    inbound: Signal<String>,
    email: Signal<String>,
    revision: Signal<usize>,
) -> Result<impl View + '_> {
    let _ = revision.get();
    let state = install_state(cx);
    let (wizard_id, inbound_val, email_val) = (wiz_id.get(), inbound.get(), email.get());
    let (img, link, error): (Option<String>, String, Option<String>) =
        if email_val.trim().is_empty() {
            (None, String::new(), None)
        } else {
            match tokio::task::spawn_blocking(move || -> Result<(String, String), String> {
                let panel = state
                    .0
                    .lock()
                    .map_err(|_| "Состояние установки недоступно".to_owned())?
                    .panel
                    .clone()
                    .ok_or_else(|| "Сначала завершите шаг установки.".to_owned())?;
                let inbound_id: u64 = inbound_val
                    .trim()
                    .parse()
                    .map_err(|_| "Выберите inbound из списка".to_owned())?;
                let link = vpn_core::wizard_client_share_link(
                    &wizard_id,
                    &panel,
                    inbound_id,
                    email_val.trim(),
                )?;
                let img = qr_data_url(&link)?;
                Ok((img, link))
            })
            .await
            {
                Ok(Ok((img, link))) => (Some(img), link, None),
                Ok(Err(e)) => (None, String::new(), Some(e)),
                Err(e) => (None, String::new(), Some(format!("Сбой: {e}"))),
            }
        };
    Ok(view! {
        <div>
            if img.is_some() {
                <img src=(img.clone().unwrap_or_default()) alt="QR-код клиента">
                <label>"Ссылка" <input type="text" readonly="" value=(link)></label>
            } else {
                <p class="hint">"QR-код появится после создания клиента."</p>
            }
            if error.is_some() {
                <p class="error">(error.clone().unwrap_or_default())</p>
            }
        </div>
    })
}

// ---------------------------------------------------------------------------
// Page.
// ---------------------------------------------------------------------------

#[query_params(error = bad_request)]
struct WizardQuery {
    host: Option<String>,
}

#[page("/wizard")]
async fn wizard(cx: &Cx) -> Result<impl View + '_> {
    let query = query_params::<WizardQuery>(cx)?;
    let host_id = query.host.clone().unwrap_or_default();
    let (prefill, keys, templates) = tokio::task::spawn_blocking(
        move || -> (
            Option<(String, String, String, String)>,
            Vec<(String, String, String)>,
            Vec<(String, String, String, String, u32, String)>,
        ) {
            let host = if host_id.is_empty() {
                None
            } else {
                vpn_core::hosts::list_hosts()
                    .unwrap_or_default()
                    .into_iter()
                    .find(|h| h.id == host_id)
                    .map(|h| {
                        (
                            h.name,
                            h.ssh_target,
                            h.ssh_key.unwrap_or_default(),
                            h.country.unwrap_or_default(),
                        )
                    })
            };
            let keys = vpn_core::list_ssh_keys()
                .into_iter()
                .map(|k| (k.name, k.kind, k.comment))
                .collect();
            let templates = vpn_core::list_inbound_templates()
                .into_iter()
                .map(|t| {
                    (
                        t.id.to_owned(),
                        t.name.to_owned(),
                        t.description.to_owned(),
                        t.remark.to_owned(),
                        t.port,
                        t.path.to_owned(),
                    )
                })
                .collect();
            (host, keys, templates)
        },
    )
    .await
    .map_err(|e| Error::msg(e.to_string()))?;
    let (prefill_name, prefill_target, prefill_key, prefill_country) = prefill.unwrap_or_default();
    let first_template = templates.first();
    let wizard_id_value = vpn_core::new_wizard_id().unwrap_or_else(|_| "0".repeat(32));

    let step = signal(cx, || 0usize);
    let status = signal(cx, String::new);
    let done = signal(cx, || false);
    let installed = signal(cx, || false);
    let wizard_id = signal(cx, || wizard_id_value);
    let name = signal(cx, || prefill_name);
    let country = signal(cx, || prefill_country);
    let target = signal(cx, || prefill_target);
    let auth_default = if prefill_key.is_empty() {
        "password"
    } else {
        "key"
    };
    let ssh_key = signal(cx, || prefill_key);
    let auth = signal(cx, || auth_default.to_owned());
    let password = signal(cx, String::new);
    let install_key = signal(cx, || true);
    let url_in = signal(cx, String::new);
    let token_in = signal(cx, String::new);
    let choice = signal(cx, || "new".to_owned());
    let template = signal(cx, || {
        first_template.map(|t| t.0.clone()).unwrap_or_default()
    });
    let remark = signal(cx, || {
        first_template.map(|t| t.3.clone()).unwrap_or_default()
    });
    let port = signal(cx, || {
        first_template.map(|t| t.4.to_string()).unwrap_or_default()
    });
    let sni = signal(cx, String::new);
    let path_in = signal(cx, || "/".to_owned());
    let email = signal(cx, String::new);
    let warp = signal(cx, || false);
    let client_done = signal(cx, || false);
    let inbound_rev = signal(cx, || 0usize);
    let qr_rev = signal(cx, || 0usize);

    Ok(view! {
        <html lang="ru">
        <head>
            <meta charset="utf-8">
            <meta name="viewport" content="width=device-width, initial-scale=1">
            <title>"Установка 3x-ui — Администрирование VPN"</title>
            <link rel="stylesheet" href=(ADMIN_CSS)>
            <meta name="csrf-token" content=(csrf_token())>
            runtime::script()
            dev::script()
        </head>
        <body>
        <main class="admin-app">
            <aside class="sidebar"><div class="side-title"><div class="brand-mark">"V"</div><div><strong>"Администрирование"</strong><small>"Серверы и подключения"</small></div></div><p><a href="/">"К списку серверов"</a></p></aside>
            <section class="workspace">
            <header class="workspace-head"><div><p class="eyebrow">"УСТАНОВКА 3X-UI"</p><div class="server-title-row"><h1>(if name.get().is_empty() { "Новый сервер".to_owned() } else { name.get() })</h1></div><p class="muted">(if target.get().is_empty() { "Подключение, установка панели, inbound и клиент.".to_owned() } else { target.get() })</p></div></header>
            <nav class="tabs" aria-label="Шаги установки"><span class=(if step.get() == 0 { "tab active" } else { "tab" })>"1 · Панель"</span><span class=(if step.get() == 1 { "tab active" } else { "tab" })>"2 · Inbound"</span><span class=(if step.get() == 2 { "tab active" } else { "tab" })>"3 · Клиент"</span></nav>
            if done.get() {
                <meta http-equiv="refresh" content=(format!("0; url=/servers/{}?tab=clients", wizard_id.get()))>
                <p class="status">"Сервер сохранён. " <a href=(format!("/servers/{}?tab=clients", wizard_id.get()))>"Открыть сервер"</a></p>
            }
            <section class="wizard-step" :hidden=$(step.get() != 0)>
                <h2>"1. Установка панели"</h2>
                <label>"Название" <input type="text" :value=$(name.get()) @input=$(|e: Event| name.set(e.target.value))></label>
                <label>"Страна" <input type="text" placeholder="RU" :value=$(country.get()) @input=$(|e: Event| country.set(e.target.value))></label>
                <label>"SSH-цель" <input type="text" placeholder="root@хост" :value=$(target.get()) @input=$(|e: Event| target.set(e.target.value))></label>
                <label>"SSH-ключ"
                    <select :value=$(ssh_key.get()) @change=$(|e: Event| ssh_key.set(e.target.value))>
                        <option value="">"По умолчанию"</option>
                        <option value="@system">"Системный SSH"</option>
                        for key in &keys {
                            <option value=(key.0.clone())>(format!("{} · {} · {}", key.0, key.1, key.2))</option>
                        }
                    </select>
                </label>
                <label>"Вход"
                    <select :value=$(auth.get()) @change=$(|e: Event| auth.set(e.target.value))>
                        <option value="password">"По паролю"</option>
                        <option value="key">"По ключу"</option>
                    </select>
                </label>
                <label>"SSH-пароль" <input type="password" :value=$(password.get()) @input=$(|e: Event| password.set(e.target.value))></label>
                <label class="checkline"><input type="checkbox" :checked=$(install_key.get()) @change=$(|e: Event| install_key.set(e.target.checked))> "Установить SSH-ключ на сервер"</label>
                <div class="dialog-actions">
                    <button type="button" class="primary" @click=$(async |_e: Event| {
                        status.set("".to_owned());
                        if name.get().is_empty() {
                            status.set("Укажите название сервера.".to_owned());
                        } else if target.get().is_empty() {
                            status.set("Укажите SSH-цель в формате root@хост или root@хост:порт.".to_owned());
                        } else if auth.get() == "password" {
                            if password.get().is_empty() {
                                status.set("Введите SSH-пароль.".to_owned());
                            } else {
                                let r = wiz_start_install(target.get(), auth.get(), password.get(), install_key.get(), ssh_key.get()).await;
                                password.set("".to_owned());
                                if r == "ok" {
                                    status.set("Установка запущена, журнал ниже.".to_owned());
                                } else {
                                    status.set(r);
                                }
                            }
                        } else {
                            let r = wiz_start_install(target.get(), auth.get(), password.get(), install_key.get(), ssh_key.get()).await;
                            password.set("".to_owned());
                            if r == "ok" {
                                status.set("Установка запущена, журнал ниже.".to_owned());
                            } else {
                                status.set(r);
                            }
                        }
                    })>"Установить 3x-ui"</button>
                    <button type="button" @click=$(async |_e: Event| {
                        let r = wiz_finished().await;
                        if r == "ok-done" {
                            installed.set(true);
                            let u = wiz_panel_url().await;
                            if url_in.get().is_empty() {
                                if !u.is_empty() {
                                    url_in.set(u);
                                }
                            }
                            let t = wiz_panel_token().await;
                            if token_in.get().is_empty() {
                                if !t.is_empty() {
                                    token_in.set(t);
                                }
                            }
                            status.set("Установка завершена. Нажмите «Далее».".to_owned());
                        } else if r == "ok-running" {
                            status.set("Установка ещё выполняется…".to_owned());
                        } else if r == "ok-idle" {
                            status.set("Установка не запущена. Нажмите «Установить 3x-ui».".to_owned());
                        } else {
                            status.set(r);
                        }
                    })>"Проверить готовность"</button>
                </div>
                install_log()
                <label>"Адрес панели" <input id="wiz-url" type="text" placeholder="заполнится после установки" :value=$(url_in.get()) @input=$(|e: Event| url_in.set(e.target.value))></label>
                <label>"API-токен" <input id="wiz-token" type="password" placeholder="заполнится после установки" :value=$(token_in.get()) @input=$(|e: Event| token_in.set(e.target.value))></label>
                <div class="dialog-actions">
                    <button type="button" class="primary" @click=$(async |_e: Event| {
                        if name.get().is_empty() {
                            status.set("Укажите название сервера.".to_owned());
                        } else {
                            let f = wiz_finished().await;
                            if f == "ok-idle" {
                                status.set("Сначала нажмите «Установить 3x-ui» и дождитесь конца установки.".to_owned());
                            } else if f == "ok-running" {
                                status.set("Установка ещё выполняется, дождитесь конца и нажмите «Далее» снова.".to_owned());
                            } else if f != "ok-done" {
                                status.set(f);
                            } else {
                                installed.set(true);
                                let u = wiz_panel_url().await;
                                if url_in.get().is_empty() {
                                    if !u.is_empty() {
                                        url_in.set(u);
                                    }
                                }
                                let t = wiz_panel_token().await;
                                if token_in.get().is_empty() {
                                    if !t.is_empty() {
                                        token_in.set(t);
                                    }
                                }
                                status.set("".to_owned());
                                let r = wiz_stage(wizard_id.get(), name.get(), url_in.get(), token_in.get(), target.get(), ssh_key.get()).await;
                                if r == "ok" {
                                    if sni.get().is_empty() {
                                        let d = wiz_default_sni(target.get()).await;
                                        if !d.is_empty() {
                                            sni.set(d);
                                        }
                                    }
                                    inbound_rev.increment();
                                    step.set(1);
                                } else {
                                    status.set(r);
                                }
                            }
                        }
                    })>"Далее"</button>
                </div>
            </section>
            <section class="wizard-step" :hidden=$(step.get() != 1)>
                <h2>"2. Inbound"</h2>
                inbound_select(wiz_id: wizard_id.clone(), choice: choice.clone(), revision: inbound_rev.clone())
                <label>"Шаблон"
                    <select :value=$(template.get()) @change=$(async |e: Event| {
                        template.set(e.target.value);
                        remark.set(wiz_tpl_remark(template.get()).await);
                        port.set(wiz_tpl_port(template.get()).await);
                        path_in.set(wiz_tpl_path(template.get()).await);
                    })>
                        for t in &templates {
                            <option value=(t.0.clone())>(t.1.clone())</option>
                        }
                    </select>
                </label>
                <label>"Название inbound-а" <input type="text" :value=$(remark.get()) @input=$(|e: Event| remark.set(e.target.value))></label>
                <label>"Порт" <input type="text" inputmode="numeric" :value=$(port.get()) @input=$(|e: Event| port.set(e.target.value))></label>
                <label>"SNI / домен" <input type="text" :value=$(sni.get()) @input=$(|e: Event| sni.set(e.target.value))></label>
                <label>"Путь XHTTP" <input type="text" :value=$(path_in.get()) @input=$(|e: Event| path_in.set(e.target.value))></label>
                <label class="checkline"><input type="checkbox" :checked=$(warp.get()) @change=$(|e: Event| warp.set(e.target.checked))> "Выход через Cloudflare WARP (до минуты)"</label>
                <p class="hint">"Сайты увидят адрес Cloudflare, а не сервера. Включится при нажатии «Готово»."</p>
                <div class="dialog-actions">
                    <button type="button" @click=$(async |_e: Event| { step.set(0); })>"Назад"</button>
                    <button type="button" @click=$(async |_e: Event| {
                        if remark.get().is_empty() {
                            status.set("Укажите название inbound-а.".to_owned());
                        } else if port.get().is_empty() {
                            status.set("Укажите порт.".to_owned());
                        } else if sni.get().is_empty() {
                            status.set("Укажите SNI / домен для сертификата.".to_owned());
                        } else if path_in.get().is_empty() {
                            status.set("Укажите путь XHTTP.".to_owned());
                        } else {
                            let r = wiz_create_inbound(wizard_id.get(), target.get(), template.get(), remark.get(), port.get(), sni.get(), path_in.get()).await;
                            if r == "ok" {
                                inbound_rev.increment();
                                status.set("Inbound создан, выберите его в списке.".to_owned());
                            } else {
                                status.set(r);
                            }
                        }
                    })>"Создать inbound"</button>
                    <button type="button" class="primary" @click=$(async |_e: Event| {
                        if choice.get() == "new" {
                            status.set("Создайте inbound и выберите его в списке.".to_owned());
                        } else if choice.get().is_empty() {
                            status.set("Создайте inbound и выберите его в списке.".to_owned());
                        } else {
                            status.set("".to_owned());
                            step.set(2);
                        }
                    })>"Далее"</button>
                </div>
            </section>
            <section class="wizard-step" :hidden=$(step.get() != 2)>
                <h2>"3. Клиент"</h2>
                <label>"Имя клиента" <input type="text" placeholder="user@example.com" :value=$(email.get()) @input=$(|e: Event| email.set(e.target.value))></label>
                <p class="hint">"WARP включается при нажатии «Готово», если отмечен на шаге inbound."</p>
                <div class="dialog-actions">
                    <button type="button" @click=$(async |_e: Event| { client_done.set(false); step.set(1); })>"Назад"</button>
                    <button type="button" @click=$(async |_e: Event| {
                        if email.get().is_empty() {
                            status.set("Введите имя клиента.".to_owned());
                        } else {
                            let r = wiz_create_client(wizard_id.get(), choice.get(), email.get()).await;
                            if r == "ok" {
                                client_done.set(true);
                                qr_rev.increment();
                                status.set("Клиент создан.".to_owned());
                            } else {
                                status.set(r);
                            }
                        }
                    })>"Создать клиента"</button>
                </div>
                client_qr(wiz_id: wizard_id.clone(), inbound: choice.clone(), email: email.clone(), revision: qr_rev.clone())
                <div class="dialog-actions">
                    <button type="button" class="primary" @click=$(async |_e: Event| {
                        if !client_done.get() {
                            status.set("Сначала создайте клиента и проверьте QR-код.".to_owned());
                        } else {
                            status.set("Сохраняем сервер…".to_owned());
                            let r = wiz_save(wizard_id.get(), token_in.get(), country.get(), warp.get()).await;
                            if r == "ok" {
                                done.set(true);
                                status.set("Сервер сохранён.".to_owned());
                            } else {
                                status.set(r);
                            }
                        }
                    })>"Готово"</button>
                    <button type="button" @click=$(async |_e: Event| {
                        let r = wiz_clear(wizard_id.get()).await;
                        if r == "ok" {
                            status.set("Мастер сброшен.".to_owned());
                        } else {
                            status.set(r);
                        }
                    })>"Сбросить"</button>
                </div>
            </section>
            <p class="status" role="status">(status.get())</p>
            </section>
        </main>
        <script>(Unescaped::new_unchecked("new MutationObserver(() => { const p = document.querySelector('.install-log'); if (p) p.scrollTop = p.scrollHeight; }).observe(document.body, {childList: true, subtree: true, characterData: true});".to_owned()))</script>
        <script>(Unescaped::new_unchecked("let wizRunning = false; const wizTick = async () => { try { const p = await (await fetch('/api/install_progress')).json(); const running = p.running && !p.finished; if (!wizRunning && running) { for (const id of ['wiz-url', 'wiz-token']) { const el = document.getElementById(id); if (el && el.dataset.auto) { el.value = ''; delete el.dataset.auto; } if (el) delete el.dataset.manual; } } wizRunning = running; const fill = (id, v) => { const el = document.getElementById(id); if (!el || el.dataset.manual || !v) return; if (!el.value || (el.dataset.auto && el.value !== v)) { el.value = v; el.dataset.auto = '1'; el.dispatchEvent(new Event('input', {bubbles: true})); } }; fill('wiz-url', p.url); fill('wiz-token', p.token); } catch (e) {} setTimeout(wizTick, 1000); }; document.addEventListener('input', e => { if ((e.target.id === 'wiz-url' || e.target.id === 'wiz-token') && !e.target.value) { e.target.dataset.manual = '1'; delete e.target.dataset.auto; } }, true); setTimeout(wizTick, 1000);".to_owned()))</script>
        </body>
        </html>
    })
}

// ---------------------------------------------------------------------------
// Mounting: none here by design. `mod wizard;` in `src/main.rs` is enough:
// every handler above carries an explicit absolute path and the scaffold's
// `.discover()` collects it (see the module docs). A `pub fn routes()`
// builder hook was deliberately removed — calling it alongside `.discover()`
// would register every handler twice and panic in `RouterBuilder::build()`.
// ---------------------------------------------------------------------------
