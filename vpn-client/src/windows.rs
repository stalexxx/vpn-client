//! Windows client: import links and connect through Xray's TUN (wintun). No administration features.
//!
//! The app must be started as administrator; it starts `vpnclient-xray.exe` itself —
//! there is no separate helper service. The wintun adapter vanishes with the process, so no DNS/route
//! journal is needed: stopping Xray restores the network.
use serde_json::json;
use vpn_core::browser_proxy::{self, Mode};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const TUN_NAME: &str = "VPNClient";
const XRAY_EXE: &str = "vpnclient-xray.exe";

#[derive(Default)]
pub struct Engine {
    child: Mutex<Option<Child>>,
    /// (share link, relay, loopback stats API port, routing) of the running tunnel.
    current: Mutex<Option<(String, Option<String>, u16, Option<vpn_core::profile::RoutingBlock>)>>,
    op: Mutex<()>,
}

fn exe_dir() -> Result<PathBuf, String> {
    std::env::current_exe()
        .map_err(|e| e.to_string())?
        .parent()
        .map(PathBuf::from)
        .ok_or_else(|| "Путь приложения недоступен".to_owned())
}
fn bin_dir() -> Result<PathBuf, String> {
    Ok(exe_dir()?.join("bin"))
}
fn resources_dir() -> Result<PathBuf, String> {
    Ok(exe_dir()?.join("resources"))
}
fn runtime_dir() -> Result<PathBuf, String> {
    let dir = vpn_core::compat::data_dir()?.join("runtime");
    fs::create_dir_all(&dir).map_err(|e| format!("Не удалось создать {}: {e}", dir.display()))?;
    Ok(dir)
}
fn log_path() -> Result<PathBuf, String> {
    Ok(runtime_dir()?.join("xray.log"))
}
fn log_level_path() -> Result<PathBuf, String> {
    Ok(runtime_dir()?.join("log-level"))
}
fn verbose() -> bool {
    log_level_path()
        .ok()
        .and_then(|p| fs::read_to_string(p).ok())
        .is_some_and(|v| v.trim() == "info")
}
fn hidden(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

fn running(engine: &Engine) -> bool {
    let mut guard = match engine.child.lock() {
        Ok(g) => g,
        Err(_) => return false,
    };
    match guard.as_mut() {
        Some(child) => match child.try_wait() {
            Ok(None) => true,
            _ => {
                *guard = None;
                false
            }
        },
        None => false,
    }
}
fn kill_xray(engine: &Engine) {
    if let Ok(mut guard) = engine.child.lock() {
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    if let Ok(mut current) = engine.current.lock() {
        *current = None;
    }
    vpn_core::probe::set_tunnel_up(false);
    // A previous crashed run may have left an orphan holding the adapter. The browser proxy is not the tunnel:
    // its own process is kept, found by its PID in the record.
    let keep: Vec<u32> = [current_proxy(Mode::Vpn), current_proxy(Mode::Direct)]
        .into_iter()
        .flatten()
        .map(|record| record.pid)
        .collect();
    for pid in xray_pids().into_iter().filter(|pid| !keep.contains(pid)) {
        let _ = hidden("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn log_tail() -> String {
    let text = log_path()
        .ok()
        .and_then(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();
    text.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("нет сообщения журнала")
        .to_owned()
}
fn adapter_exists() -> bool {
    hidden("netsh")
        .args(["interface", "ipv4", "show", "interfaces"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains(TUN_NAME))
        .unwrap_or(false)
}
fn set_tun_dns() {
    // Queries must go through the tunnel: pin public resolvers on the (temporary) TUN adapter only.
    let name = format!("name={TUN_NAME}");
    let _ = hidden("netsh")
        .args([
            "interface",
            "ipv4",
            "set",
            "dnsservers",
            &name,
            "static",
            "1.1.1.1",
            "primary",
            "validate=no",
        ])
        .status();
    let _ = hidden("netsh")
        .args([
            "interface",
            "ipv4",
            "add",
            "dnsservers",
            &name,
            "1.0.0.1",
            "index=2",
            "validate=no",
        ])
        .status();
}
fn tcp_probe(timeout: Duration) -> bool {
    let result = || -> std::io::Result<bool> {
        let addr = ("1.1.1.1", 80)
            .to_socket_addrs()?
            .next()
            .ok_or(std::io::ErrorKind::NotFound)?;
        let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.write_all(b"HEAD / HTTP/1.0\r\nHost: 1.1.1.1\r\nConnection: close\r\n\r\n")?;
        let mut reply = [0u8; 16];
        let len = stream.read(&mut reply)?;
        Ok(reply[..len].starts_with(b"HTTP/"))
    };
    result().unwrap_or(false)
}

fn relay_for(id: &str, link: &str) -> Result<Option<String>, String> {
    if link.starts_with("hysteria2://") {
        Ok(Some(vpn_core::imported_relay_link(id)?.ok_or("Для Hysteria 2 в этой сети нужен доступный VLESS/XHTTP relay: импортируйте vless-ссылку (XHTTP)")?))
    } else if vpn_core::profile::vless_config(link, 10808)?["outbounds"][0]["streamSettings"]
        ["security"]
        == "reality"
    {
        vpn_core::reality_relay_link()
    } else {
        Ok(None)
    }
}

/// Starts Xray with `link`; any failure leaves nothing running.
fn start(
    engine: &Engine,
    link: &str,
    relay: Option<&str>,
    routing: Option<&vpn_core::profile::RoutingBlock>,
) -> Result<String, String> {
    let xray = bin_dir()?.join(XRAY_EXE);
    if !xray.is_file() {
        return Err(format!(
            "Не найден {}: переустановите приложение",
            xray.display()
        ));
    }
    let api_port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .map_err(|e| e.to_string())?;
    let bypass = vpn_core::read_bypass()?;
    let mut config = vpn_core::profile::vless_tun_config_with_routing(
        link,
        TUN_NAME,
        relay,
        verbose(),
        Some(&vpn_core::profile::ApiListen::Tcp(api_port)),
        &bypass,
        routing,
    )?;
    // Windows restarts Xray when switching profiles; its unauthenticated API needs statistics only.
    config["api"]["services"] = json!(["StatsService"]);
    let config_path = runtime_dir()?.join("config.json");
    fs::write(&config_path, config.to_string())
        .map_err(|e| format!("Не удалось записать конфигурацию: {e}"))?;
    let assets = resources_dir()?;
    let check = hidden(&xray)
        .env("XRAY_LOCATION_ASSET", &assets)
        .args(["run", "-test", "-config"])
        .arg(&config_path)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;
    if !check.status.success() {
        let _ = fs::remove_file(&config_path);
        return Err(format!(
            "Xray отклонил конфигурацию: {}",
            String::from_utf8_lossy(&check.stderr).trim()
        ));
    }
    let log = fs::File::create(log_path()?).map_err(|e| e.to_string())?;
    let log_err = log.try_clone().map_err(|e| e.to_string())?;
    let mut child = hidden(&xray)
        .current_dir(bin_dir()?)
        .env("XRAY_LOCATION_ASSET", &assets)
        .args(["run", "-config"])
        .arg(&config_path)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .spawn()
        .map_err(|e| format!("Не удалось запустить Xray: {e}"))?;
    let fail = |child: &mut Child, reason: String| -> Result<String, String> {
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_file(&config_path);
        Err(reason)
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut ready = false;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return fail(&mut child, format!("Xray завершился при запуске ({status}): {}. Приложение должно работать от имени администратора, рядом с ним должен лежать wintun.dll.", log_tail())),
            Ok(None) => {},
            Err(e) => return fail(&mut child, format!("Не удалось проверить процесс Xray: {e}")),
        }
        if adapter_exists() {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(300));
    }
    if !ready {
        let reason = format!("Xray не поднял TUN-адаптер: {}", log_tail());
        return fail(&mut child, reason);
    }
    set_tun_dns();
    // Traffic must actually pass through the server before we call it connected.
    let probe_deadline = Instant::now() + Duration::from_secs(12);
    let mut ok = false;
    while Instant::now() < probe_deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return fail(
                &mut child,
                format!(
                    "Xray завершился во время проверки ({status}): {}",
                    log_tail()
                ),
            );
        }
        if tcp_probe(Duration::from_secs(4)) {
            ok = true;
            break;
        }
        thread::sleep(Duration::from_millis(500));
    }
    if !ok {
        return fail(
            &mut child,
            "VPN запущен, но трафик через сервер не проходит.".to_owned(),
        );
    }
    *engine
        .child
        .lock()
        .map_err(|_| "Состояние VPN недоступно")? = Some(child);
    vpn_core::probe::set_tunnel_up(true);
    *engine
        .current
        .lock()
        .map_err(|_| "Состояние VPN недоступно")? =
        Some((
            link.to_owned(),
            relay.map(str::to_owned),
            api_port,
            routing.cloned(),
        ));
    Ok(format!(
        "VPN подключён через адаптер {TUN_NAME}; системный трафик направлен в TUN."
    ))
}

fn connect_imported(engine: &Engine, id: &str) -> Result<String, String> {
    let _op = engine.op.lock().map_err(|_| "Управление VPN недоступно")?;
    // The VPN-mode browser proxy cannot run beside the tunnel. A direct one keeps running.
    if current_proxy(Mode::Vpn).is_some() {
        stop_proxy_process(Mode::Vpn)?;
    }
    let link = vpn_core::imported_share_link(id)?;
    let relay = relay_for(id, &link)?;
    let routing = vpn_core::subscription::routing_for_profile(id)?;
    let was_running = running(engine);
    let previous = engine
        .current
        .lock()
        .map_err(|_| "Состояние VPN недоступно")?
        .clone();
    if was_running {
        if previous
            .as_ref()
            .is_some_and(|(l, r, _, rt)| *l == link && *r == relay && *rt == routing)
        {
            return Ok("VPN уже подключён к этому профилю.".into());
        }
        kill_xray(engine);
    } else {
        kill_xray(engine);
    }
    match start(engine, &link, relay.as_deref(), routing.as_ref()) {
        Ok(message) => Ok(message),
        Err(error) => {
            // A failed switch brings the previous profile back.
            if let (true, Some((old_link, old_relay, _, old_routing))) = (was_running, previous) {
                return match start(
                    engine,
                    &old_link,
                    old_relay.as_deref(),
                    old_routing.as_ref(),
                ) {
                    Ok(_) => Err(format!("{error}; возвращён прежний профиль")),
                    Err(second) => Err(format!(
                        "{error}; прежний профиль тоже не поднялся: {second}"
                    )),
                };
            }
            Err(error)
        }
    }
}


// ---- Browser proxy ------------------------------------------------------------------------------------------
// A separate Xray process on 127.0.0.1, next to the tunnel. Its PID and port are kept in `proxy-process.json`, so
// the state survives an app restart. A recorded PID is trusted only while tasklist still shows our Xray image.

// Each proxy kind has its own record and log, so the two can run together.
const PROXY_RECORD: &str = "proxy-process.json";
const DIRECT_RECORD: &str = "proxy-direct.json";
const PROXY_CONFIG: &str = "proxy-config.json";
const PROXY_LOG: &str = "proxy.log";
const DIRECT_LOG: &str = "proxy-direct.log";

struct ProxyRecord {
    pid: u32,
    port: u16,
    mode: Mode,
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Vpn => "vpn",
        Mode::Direct => "direct",
    }
}
fn record_path(mode: Mode) -> Result<PathBuf, String> {
    Ok(runtime_dir()?.join(match mode {
        Mode::Vpn => PROXY_RECORD,
        Mode::Direct => DIRECT_RECORD,
    }))
}
fn log_file(mode: Mode) -> &'static str {
    match mode {
        Mode::Vpn => PROXY_LOG,
        Mode::Direct => DIRECT_LOG,
    }
}
fn read_record(mode: Mode) -> Option<ProxyRecord> {
    let value: serde_json::Value = serde_json::from_slice(&fs::read(record_path(mode).ok()?).ok()?).ok()?;
    let mode = match value["mode"].as_str()? {
        "vpn" => Mode::Vpn,
        "direct" => Mode::Direct,
        _ => return None,
    };
    Some(ProxyRecord {
        pid: u32::try_from(value["pid"].as_u64()?).ok()?,
        port: u16::try_from(value["port"].as_u64()?).ok()?,
        mode,
    })
}
/// PIDs of every running `vpnclient-xray.exe` (the tunnel, the proxy, or an orphan of either).
fn xray_pids() -> Vec<u32> {
    hidden("tasklist")
        .args(["/FI", &format!("IMAGENAME eq {XRAY_EXE}"), "/FO", "CSV", "/NH"])
        .output()
        .map(|o| browser_proxy::parse_tasklist_pids(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}
/// The running proxy of this kind, if the recorded PID is still our Xray; a stale record is removed.
fn current_proxy(mode: Mode) -> Option<ProxyRecord> {
    let record = read_record(mode)?;
    if xray_pids().contains(&record.pid) {
        return Some(record);
    }
    if let Ok(path) = record_path(mode) {
        let _ = fs::remove_file(path);
    }
    None
}
fn stop_proxy_process(mode: Mode) -> Result<(), String> {
    if let Some(record) = current_proxy(mode) {
        let _ = hidden("taskkill")
            .args(["/F", "/PID", &record.pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        for _ in 0..50 {
            if !xray_pids().contains(&record.pid) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if xray_pids().contains(&record.pid) {
            return Err("Не удалось остановить прокси: процесс Xray не завершился.".into());
        }
    }
    if let Ok(path) = record_path(mode) {
        let _ = fs::remove_file(path);
    }
    Ok(())
}
fn proxy_log_tail(mode: Mode) -> String {
    let text = runtime_dir()
        .ok()
        .and_then(|d| fs::read_to_string(d.join(log_file(mode))).ok())
        .unwrap_or_default();
    text.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("нет сообщения журнала")
        .to_owned()
}
/// Physical adapter of the default route, as PowerShell reports it (metric-sorted). The tunnel's adapter is skipped.
fn primary_interface() -> Result<String, String> {
    let script = r#"[Console]::OutputEncoding=[Text.Encoding]::UTF8; Get-NetRoute -DestinationPrefix '0.0.0.0/0' -AddressFamily IPv4 -ErrorAction SilentlyContinue | ForEach-Object { [pscustomobject]@{ M = [int]$_.RouteMetric + [int](Get-NetIPInterface -InterfaceIndex $_.InterfaceIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue).InterfaceMetric; A = $_.InterfaceAlias } } | Sort-Object M | ForEach-Object { "$($_.M)|$($_.A)" }"#;
    let output = hidden("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .map_err(|e| format!("Не удалось определить сетевой интерфейс: {e}"))?;
    browser_proxy::pick_primary_interface(&String::from_utf8_lossy(&output.stdout), TUN_NAME)
        .ok_or_else(|| "Нет подключения к сети: физический интерфейс не найден".into())
}
fn profile_inputs(id: &str) -> Result<(String, Option<String>, Option<vpn_core::profile::RoutingBlock>), String> {
    let link = vpn_core::imported_share_link(id)?;
    let relay = relay_for(id, &link)?;
    let routing = vpn_core::subscription::routing_for_profile(id)?;
    Ok((link, relay, routing))
}
fn proxy_config(mode: Mode, profile: Option<&str>, port: u16) -> Result<serde_json::Value, String> {
    match mode {
        Mode::Vpn => {
            let id = profile.ok_or("Выберите импортированную конфигурацию")?;
            let (link, relay, routing) = profile_inputs(id)?;
            if link.starts_with(vpn_core::awglink::SCHEME) {
                return Err("Прокси через VPN в Windows пока не поддерживает AmneziaWG: выберите VLESS-конфигурацию или режим «Напрямую».".into());
            }
            let bypass = vpn_core::read_bypass()?;
            vpn_core::profile::vless_proxy_config(&link, relay.as_deref(), port, &bypass, routing.as_ref())
        }
        Mode::Direct => {
            // Bound to the physical adapter (IP_UNICAST_IF), so it keeps going out directly when the tunnel comes up.
            let interface = primary_interface()?;
            vpn_core::profile::direct_proxy_config(port, Some(&interface))
        }
    }
}
fn start_proxy(engine: &Engine, mode: Mode, port: u16, profile: Option<&str>) -> Result<String, String> {
    if mode == Mode::Vpn && running(engine) {
        return Err("Сначала отключите VPN: прокси через VPN не может работать рядом с туннелем. Прокси «напрямую» работает и с VPN.".into());
    }
    let config = proxy_config(mode, profile, port)?;
    let xray = bin_dir()?.join(XRAY_EXE);
    if !xray.is_file() {
        return Err(format!("Не найден {}: переустановите приложение", xray.display()));
    }
    let assets = resources_dir()?;
    let config_path = runtime_dir()?.join(PROXY_CONFIG);
    fs::write(&config_path, config.to_string())
        .map_err(|e| format!("Не удалось записать конфигурацию прокси: {e}"))?;
    let check = hidden(&xray)
        .env("XRAY_LOCATION_ASSET", &assets)
        .args(["run", "-test", "-config"])
        .arg(&config_path)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;
    if !check.status.success() {
        let _ = fs::remove_file(&config_path);
        return Err(format!(
            "Xray отклонил конфигурацию прокси: {}",
            String::from_utf8_lossy(&check.stderr).trim()
        ));
    }
    stop_proxy_process(mode)?;
    // Nothing else may hold the port; the probe listener is dropped at the end of this statement.
    std::net::TcpListener::bind(("127.0.0.1", port))
        .map_err(|_| format!("Порт {port} уже занят другой программой"))?;
    let log = fs::File::create(runtime_dir()?.join(log_file(mode))).map_err(|e| e.to_string())?;
    let log_err = log.try_clone().map_err(|e| e.to_string())?;
    let mut child = hidden(&xray)
        .current_dir(bin_dir()?)
        .env("XRAY_LOCATION_ASSET", &assets)
        .args(["run", "-config"])
        .arg(&config_path)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .spawn()
        .map_err(|e| format!("Не удалось запустить Xray: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let ready = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let _ = fs::remove_file(&config_path);
                return Err(format!("Прокси не запустился ({status}): {}", proxy_log_tail(mode)));
            }
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&config_path);
                return Err(format!("Не удалось проверить процесс прокси: {e}"));
            }
        }
        if TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(300)).is_ok() {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        thread::sleep(Duration::from_millis(200));
    };
    let _ = fs::remove_file(&config_path);
    if !ready {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("Прокси не открыл порт {port}: {}", proxy_log_tail(mode)));
    }
    let pid = child.id();
    // Dropping the handle does not stop the process; the PID in the record is what we manage from now on.
    drop(child);
    let record = json!({"pid": pid, "port": port, "mode": mode_name(mode)}).to_string();
    if let Err(e) = fs::write(record_path(mode)?, record) {
        let _ = hidden("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        return Err(format!("Не удалось сохранить состояние прокси: {e}"));
    }
    Ok(format!(
        "Прокси 127.0.0.1:{port} запущен ({}).",
        if mode == Mode::Direct { "напрямую" } else { "через VPN" }
    ))
}

/// Status for the settings panel: the saved settings and the running proxies (same shape as on macOS).
pub fn browser_proxy_json() -> String {
    match browser_proxy::settings() {
        Ok(settings) => json!({
            "available": true,
            "connect": settings.connect,
            "proxyPort": settings.proxy_port,
            "directEnabled": settings.direct_enabled,
            "directPort": settings.direct_port,
            "running": {
                "direct": current_proxy(Mode::Direct).map(|r| r.port),
                "vpn": current_proxy(Mode::Vpn).map(|r| r.port),
            },
        })
        .to_string(),
        Err(error) => json!({"error": error}).to_string(),
    }
}

/// Saves the proxy settings and makes the direct proxy follow them.
pub fn set_browser_proxy_settings(connect: &str, proxy_port: &str, direct_enabled: bool, direct_port: &str) -> String {
    let engine = engine();
    let _op = match engine.op.lock() {
        Ok(guard) => guard,
        Err(_) => return "Ошибка: управление VPN недоступно".into(),
    };
    let result = (|| -> Result<String, String> {
        let connect = match connect {
            "vpn" => browser_proxy::Target::Vpn,
            "proxy" => browser_proxy::Target::Proxy,
            _ => return Err("Подключать: VPN или прокси".into()),
        };
        let settings = browser_proxy::Settings {
            connect,
            proxy_port: browser_proxy::check_port(proxy_port.trim().parse::<u32>().map_err(|_| "Порт прокси: от 1024 до 65535")?)?,
            direct_enabled,
            direct_port: browser_proxy::check_port(direct_port.trim().parse::<u32>().map_err(|_| "Порт прямого прокси: от 1024 до 65535")?)?,
        };
        browser_proxy::save_settings(&settings)?;
        apply_direct(engine, &settings)
    })();
    result.unwrap_or_else(|e| format!("Ошибка: {e}"))
}

/// Makes the direct proxy follow the settings: running on its port while the option is on, stopped otherwise.
fn apply_direct(engine: &Engine, settings: &browser_proxy::Settings) -> Result<String, String> {
    if browser_proxy::direct_wanted(settings) {
        if current_proxy(Mode::Direct).is_some_and(|r| r.port == settings.direct_port) {
            return Ok(format!("Прямой прокси работает на порту {}", settings.direct_port));
        }
        start_proxy(engine, Mode::Direct, settings.direct_port, None)
    } else {
        stop_proxy_process(Mode::Direct)?;
        Ok("Прямой прокси не запущен".into())
    }
}

/// Called once at app start: the direct proxy starts when its option is on.
pub fn start_browser_proxy() -> String {
    let engine = engine();
    let _op = match engine.op.lock() {
        Ok(guard) => guard,
        Err(_) => return String::new(),
    };
    match browser_proxy::settings().and_then(|s| apply_direct(engine, &s)) {
        Ok(_) => String::new(),
        Err(error) => format!("Прямой прокси не запустился: {error}"),
    }
}

/// Stops both proxies (app exit). The tunnel is handled by `disconnect`.
pub fn stop_all_proxies() -> Result<(), String> {
    let vpn = stop_proxy_process(Mode::Vpn);
    let direct = stop_proxy_process(Mode::Direct);
    vpn.and(direct)
}

/// Whether the main connect button connects the proxy through the selected profile rather than the tunnel.
fn connects_proxy() -> Result<Option<u16>, String> {
    let settings = browser_proxy::settings()?;
    Ok((settings.connect == browser_proxy::Target::Proxy).then_some(settings.proxy_port))
}
pub fn status() -> bool {
    match connects_proxy() {
        // The tunnel may still be up after the switch to the proxy: connected means either runs.
        Ok(Some(_)) => current_proxy(Mode::Vpn).is_some() || running(engine()),
        _ => running(engine()),
    }
}
pub fn connect(id: &str) -> Result<String, String> {
    match connects_proxy()? {
        Some(port) => {
            let engine = engine();
            let _op = engine.op.lock().map_err(|_| "Управление VPN недоступно")?;
            start_proxy(engine, Mode::Vpn, port, Some(id))
        }
        None => connect_imported(engine(), id),
    }
}
pub fn disconnect() -> Result<(), String> {
    let state = engine();
    let _guard = state.op.lock().map_err(|_| "Управление VPN недоступно")?;
    if connects_proxy()?.is_some() {
        stop_proxy_process(Mode::Vpn)?;
    }
    kill_xray(state);
    Ok(())
}
pub fn log_level() -> String { if verbose() { "info" } else { "warning" }.into() }
pub fn set_log_level(value: &str) -> Result<(), String> {
    fs::write(log_level_path()?, value).map_err(|e| e.to_string())
}
fn engine() -> &'static Engine {
    static ENGINE: std::sync::OnceLock<Engine> = std::sync::OnceLock::new();
    ENGINE.get_or_init(Engine::default)
}

pub fn stats() -> Result<serde_json::Value, String> {
    let port = engine().current.lock().map_err(|_| "Состояние VPN недоступно")?
        .as_ref().map(|current| current.2).ok_or("VPN не подключён")?;
    let out = hidden(bin_dir()?.join(XRAY_EXE))
        .args(["api", "statsquery", "-t", "2"])
        .arg(format!("--server=127.0.0.1:{port}"))
        .stdin(Stdio::null()).stderr(Stdio::null()).output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() { return Err("Статистика Xray недоступна".into()); }
    vpn_core::traffic::parse_stats(&out.stdout)
}
