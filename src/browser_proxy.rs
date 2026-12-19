//! Browser proxy: SOCKS5 + HTTP listeners on 127.0.0.1 for the browser. Two kinds run side by side:
//!
//! - the VPN proxy carries the selected profile through Xray, like the tunnel but without changing system routes,
//!   DNS or system proxy settings. Exclusions and subscription routing apply. It cannot run next to the system
//!   VPN, whose routes would capture the proxy's own connections.
//! - the direct proxy sends every connection out of the physical interface and does not use any VPN. It is
//!   started by the option in the settings and survives the VPN.
//!
//! The settings, the kinds and the small parsers are shared by all platforms. Starting the Xray processes is done
//! by the macOS client here and by the Windows client in its own module.
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

#[cfg(target_os = "macos")]
use crate::{helper, profile, vpn_control, xray::XrayState};
#[cfg(target_os = "macos")]
use std::{
    io::Write,
    process::{Command, Stdio},
    sync::OnceLock,
};

const MIN_PORT: u16 = 1024;
pub const DEFAULT_PORT: u16 = 10809;
pub const DEFAULT_DIRECT_PORT: u16 = 10810;

/// The kind of a browser proxy: through the selected profile, or direct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Vpn,
    Direct,
}

/// What the main connect button connects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    #[default]
    Vpn,
    Proxy,
}

/// Persisted settings. Whether anything runs is a runtime state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// The main connect button connects the VPN, or the proxy through the selected profile on `proxy_port`.
    #[serde(default)]
    pub connect: Target,
    #[serde(default = "default_port")]
    pub proxy_port: u16,
    /// While on, the direct proxy runs on `direct_port` without being started by hand.
    #[serde(default)]
    pub direct_enabled: bool,
    #[serde(default = "default_direct_port")]
    pub direct_port: u16,
}
impl Default for Settings {
    fn default() -> Self {
        Settings {
            connect: Target::Vpn,
            proxy_port: DEFAULT_PORT,
            direct_enabled: false,
            direct_port: DEFAULT_DIRECT_PORT,
        }
    }
}
fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_direct_port() -> u16 {
    DEFAULT_DIRECT_PORT
}

/// Settings saved before the connect target and the direct option existed: one mode and one port.
#[derive(Deserialize)]
struct LegacySettings {
    #[serde(default)]
    mode: Mode,
    #[serde(default)]
    port: u32,
}

/// The direct proxy runs only next to the VPN: when the proxy replaces the VPN there is nothing for it to be beside.
/// The option itself is kept, so returning to the VPN starts the direct proxy again.
pub fn direct_wanted(settings: &Settings) -> bool {
    settings.direct_enabled && settings.connect == Target::Vpn
}

/// Which proxies are running and on which ports; `None` when that kind is stopped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Running {
    pub direct: Option<u16>,
    pub vpn: Option<u16>,
}

/// Accept a port typed by the user: 1024..=65535.
pub fn check_port(port: u32) -> Result<u16, String> {
    u16::try_from(port)
        .ok()
        .filter(|p| *p >= MIN_PORT)
        .ok_or_else(|| format!("Порт прокси: от {MIN_PORT} до 65535"))
}

/// The two ports must be valid and different: both proxies can run at the same time.
pub fn validate(settings: &Settings) -> Result<(), String> {
    check_port(u32::from(settings.proxy_port))?;
    check_port(u32::from(settings.direct_port))?;
    if settings.proxy_port == settings.direct_port {
        return Err("Порты прокси через VPN и прямого прокси должны различаться".into());
    }
    Ok(())
}

fn settings_path() -> Result<PathBuf, String> {
    Ok(crate::compat::data_dir()?.join("browser-proxy.json"))
}

/// The settings as stored. Ports are read wide, so an out-of-range value falls back to the default instead of
/// failing the whole file.
#[derive(Deserialize)]
struct StoredSettings {
    #[serde(default)]
    connect: Target,
    #[serde(default)]
    proxy_port: Option<u32>,
    #[serde(default)]
    direct_enabled: bool,
    #[serde(default)]
    direct_port: Option<u32>,
}

/// Reads the settings, including the format saved before the connect target and the direct option existed.
pub fn parse_settings(bytes: &[u8]) -> Result<Settings, String> {
    let invalid = || "Некорректные настройки прокси".to_owned();
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    let has = |key: &str| value.get(key).is_some();
    let is_legacy = (has("mode") || has("port")) && !has("connect") && !has("proxy_port") && !has("direct_enabled");
    let usable = |port: Option<u32>, default: u16| port.and_then(|p| check_port(p).ok()).unwrap_or(default);
    let mut settings = if is_legacy {
        let legacy: LegacySettings = serde_json::from_value(value).map_err(|_| invalid())?;
        let port = usable(Some(legacy.port), DEFAULT_PORT);
        match legacy.mode {
            // A direct proxy saved as the mode becomes the direct option on the same port.
            Mode::Direct => Settings {
                direct_enabled: true,
                direct_port: port,
                ..Settings::default()
            },
            Mode::Vpn => Settings {
                proxy_port: port,
                ..Settings::default()
            },
        }
    } else {
        let stored: StoredSettings = serde_json::from_value(value).map_err(|_| invalid())?;
        Settings {
            connect: stored.connect,
            proxy_port: usable(stored.proxy_port, DEFAULT_PORT),
            direct_enabled: stored.direct_enabled,
            direct_port: usable(stored.direct_port, DEFAULT_DIRECT_PORT),
        }
    };
    if settings.proxy_port == settings.direct_port {
        settings.direct_port = DEFAULT_DIRECT_PORT;
        if settings.proxy_port == DEFAULT_DIRECT_PORT {
            settings.proxy_port = DEFAULT_PORT;
        }
    }
    Ok(settings)
}

pub fn settings() -> Result<Settings, String> {
    match fs::read(settings_path()?) {
        Ok(bytes) => parse_settings(&bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn save_settings(settings: &Settings) -> Result<(), String> {
    validate(settings)?;
    let path = settings_path()?;
    fs::create_dir_all(path.parent().ok_or("Некорректный путь настроек")?)
        .map_err(|e| e.to_string())?;
    let temp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec(settings).map_err(|e| e.to_string())?;
    fs::write(&temp, bytes).map_err(|e| e.to_string())?;
    fs::rename(&temp, &path).map_err(|e| e.to_string())
}

/// Process ids of `tasklist /FO CSV /NH` output: the second column of each line, e.g.
/// `"vpnclient-xray.exe","1234","Console","1","12,345 K"`.
pub fn parse_tasklist_pids(text: &str) -> Vec<u32> {
    text.lines()
        .filter_map(|line| {
            let column = line.split(',').nth(1)?;
            column.trim().trim_matches('"').parse().ok()
        })
        .collect()
}

/// The physical adapter from PowerShell lines `metric|alias`, already sorted by metric: the first alias that is not
/// `exclude` (the tunnel's own adapter).
pub fn pick_primary_interface(output: &str, exclude: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let (metric, alias) = line.trim().split_once('|')?;
        let alias = alias.trim();
        (metric.trim().parse::<u32>().is_ok() && !alias.is_empty() && alias != exclude)
            .then(|| alias.to_owned())
    })
}

/// The running browser proxies.
#[cfg(target_os = "macos")]
pub fn running() -> Running {
    Running {
        direct: crate::xray::running_proxy(true),
        vpn: crate::xray::running_proxy(false),
    }
}

/// Xray states of the two proxy kinds. Statics, so that dropping a temporary state never stops a proxy.
#[cfg(target_os = "macos")]
fn direct_state() -> &'static XrayState {
    static STATE: OnceLock<XrayState> = OnceLock::new();
    STATE.get_or_init(XrayState::default)
}
#[cfg(target_os = "macos")]
fn vpn_state() -> &'static XrayState {
    static STATE: OnceLock<XrayState> = OnceLock::new();
    STATE.get_or_init(XrayState::default)
}

/// Starts the direct proxy on `port`. Does nothing when it already runs there; restarts it on another port.
#[cfg(target_os = "macos")]
pub fn start_direct(port: u16) -> Result<String, String> {
    if crate::xray::running_proxy(true) == Some(port) {
        return Ok(format!("Прямой прокси работает на порту {port}"));
    }
    stop_direct()?;
    // Always bound to the physical adapter: a proxy started while no tunnel is up must keep going out directly
    // after the tunnel comes up later.
    let interface = primary_interface()?;
    let config = profile::direct_proxy_config(port, Some(&interface))?;
    launch(direct_state(), config, port, true)
}

#[cfg(target_os = "macos")]
pub fn stop_direct() -> Result<(), String> {
    crate::xray::stop_proxy(direct_state(), true)
}

/// Starts the VPN proxy for the profile on `port`. It cannot run while the system VPN is up.
#[cfg(target_os = "macos")]
pub fn start_vpn(profile_id: &str, port: u16) -> Result<String, String> {
    if helper::status().unwrap_or(false) {
        return Err(
            "Сначала отключите VPN: прокси через VPN не может идти через подключённый системный туннель. Прокси «напрямую» работает и с VPN."
                .into(),
        );
    }
    stop_vpn()?;
    let result = (|| {
        let (link, relay, routing) = vpn_control::tunnel_inputs(profile_id)?;
        // An AmneziaWG profile goes through its own client, bound to the physical interface; Xray dials that
        // client's loopback SOCKS5 server.
        let (link, relay) = if link.starts_with(crate::awglink::SCHEME) {
            (start_awg_client(&link, &primary_interface()?)?, None)
        } else {
            (link, relay)
        };
        let bypass = crate::read_bypass()?;
        let config = profile::vless_proxy_config(&link, relay.as_deref(), port, &bypass, routing.as_ref())?;
        launch(vpn_state(), config, port, false)
    })();
    if result.is_err() {
        // Nothing of a failed start may keep running, the AmneziaWG client included.
        stop_awg_client();
    }
    result
}

#[cfg(target_os = "macos")]
pub fn stop_vpn() -> Result<(), String> {
    let result = crate::xray::stop_proxy(vpn_state(), false);
    stop_awg_client();
    result
}

/// Stops both browser proxies. Leaves the system VPN alone.
#[cfg(target_os = "macos")]
pub fn stop_all() -> Result<(), String> {
    let direct = stop_direct();
    let vpn = stop_vpn();
    direct.and(vpn)
}

/// Makes the direct proxy follow the settings: running on its port while the option is on, stopped otherwise.
#[cfg(target_os = "macos")]
pub fn apply_direct(settings: &Settings) -> Result<String, String> {
    if direct_wanted(settings) {
        start_direct(settings.direct_port)
    } else {
        stop_direct()?;
        Ok("Прямой прокси не запущен".into())
    }
}

#[cfg(target_os = "macos")]
fn launch(state: &XrayState, config: serde_json::Value, port: u16, direct: bool) -> Result<String, String> {
    let executable = helper::bundle_xray()?.to_string_lossy().into_owned();
    let assets = helper::bundle_resources()?.to_string_lossy().into_owned();
    crate::xray::start_with_config(state, executable, config, port, &assets, direct)
}

/// The AmneziaWG client of the VPN-mode proxy, if one runs. Lives in this process and is killed on stop.
#[cfg(target_os = "macos")]
static AWG_CLIENT: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);

#[cfg(target_os = "macos")]
fn awg_pid_path() -> Result<PathBuf, String> {
    Ok(crate::compat::data_dir()?.join("browser-proxy-awg.pid"))
}

/// Start the AmneziaWG client for `link` as a loopback SOCKS5 server pinned to `interface`, exactly as the tunnel
/// does, and return the `socks5://` link that Xray dials. The configuration goes in over stdin, never onto disk.
#[cfg(target_os = "macos")]
fn start_awg_client(link: &str, interface: &str) -> Result<String, String> {
    use std::{io::Read, sync::mpsc, thread, time::Duration};
    let conf = crate::awglink::link_to_conf(link)?;
    let binary = helper::bundle_awgsocks()?;
    let mut raw = [0u8; 32];
    crate::compat::random_bytes(&mut raw)?;
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let (user, pass) = (hex(&raw[..16]), hex(&raw[16..]));
    let log_path = crate::compat::data_dir()?.join("browser-proxy-awg.log");
    let log = fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let mut child = Command::new(&binary)
        .args(["-", "127.0.0.1:0"])
        .env("AWG_BIND_IFACE", interface)
        .env("AWG_SOCKS_USER", &user)
        .env("AWG_SOCKS_PASS", &pass)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log))
        .spawn()
        .map_err(|e| format!("Не удалось запустить клиент AmneziaWG: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // Closing stdin (end of the block) tells the client the configuration is complete.
        let _ = stdin.write_all(conf.as_bytes());
    }
    let mut stdout = child.stdout.take().ok_or("Не удалось запустить клиент AmneziaWG")?;
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut line = [0u8; 64];
        let len = stdout.read(&mut line).unwrap_or(0);
        let _ = sender.send(String::from_utf8_lossy(&line[..len]).into_owned());
    });
    let line = receiver.recv_timeout(Duration::from_secs(10)).unwrap_or_default();
    let port = line
        .lines()
        .next()
        .and_then(|l| l.trim().strip_prefix("READY "))
        .and_then(|p| p.trim().parse::<u16>().ok());
    let Some(port) = port else {
        let _ = child.kill();
        let _ = child.wait();
        let log = fs::read_to_string(&log_path).unwrap_or_default();
        let last = log.lines().last().unwrap_or("нет сообщения журнала");
        return Err(format!("Клиент AmneziaWG не запустился: {last}"));
    };
    let _ = fs::write(awg_pid_path()?, child.id().to_string());
    *AWG_CLIENT.lock().map_err(|_| "Состояние прокси недоступно")? = Some(child);
    Ok(format!("socks5://{user}:{pass}@127.0.0.1:{port}"))
}

/// Stop the AmneziaWG client of the VPN-mode proxy (also a leftover one from an earlier run, found by its PID file).
#[cfg(target_os = "macos")]
pub fn stop_awg_client() {
    if let Ok(mut slot) = AWG_CLIENT.lock() {
        if let Some(mut child) = slot.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    if let Ok(path) = awg_pid_path() {
        if let Ok(pid) = fs::read_to_string(&path) {
            // Kill only a process that is still our AmneziaWG client: a PID may have been reused.
            let command = Command::new("/bin/ps")
                .args(["-p", pid.trim(), "-o", "command="])
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                .unwrap_or_default();
            if command.contains("awgsocks") {
                let _ = Command::new("/bin/kill").args(["-TERM", pid.trim()]).status();
            }
        }
        let _ = fs::remove_file(path);
    }
}

/// Name of the physical network interface that carries the default route, e.g. `en0`. SystemConfiguration keeps
/// reporting it while a tunnel is up, unlike the routing table.
#[cfg(target_os = "macos")]
pub fn primary_interface() -> Result<String, String> {
    let mut child = Command::new("/usr/sbin/scutil")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Не удалось определить сетевой интерфейс: {e}"))?;
    child
        .stdin
        .take()
        .ok_or("Не удалось определить сетевой интерфейс")?
        .write_all(b"show State:/Network/Global/IPv4\n")
        .map_err(|e| e.to_string())?;
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.trim().strip_prefix("PrimaryInterface : "))
        .map(|name| name.trim().to_owned())
        .ok_or_else(|| "Нет подключения к сети: физический интерфейс не найден".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn port_must_be_unprivileged_and_fit_16_bits() {
        assert_eq!(check_port(1023), Err("Порт прокси: от 1024 до 65535".into()));
        assert_eq!(check_port(1024), Ok(1024));
        assert_eq!(check_port(65535), Ok(65535));
        assert!(check_port(65536).is_err());
        assert!(check_port(0).is_err());
    }
    #[test]
    fn defaults_are_vpn_target_with_direct_off() {
        let d = Settings::default();
        assert_eq!((d.connect, d.proxy_port, d.direct_enabled, d.direct_port), (Target::Vpn, 10809, false, 10810));
        assert!(validate(&d).is_ok());
    }
    #[test]
    fn direct_runs_only_next_to_the_vpn() {
        let on = Settings { direct_enabled: true, ..Settings::default() };
        assert!(direct_wanted(&on));
        assert!(!direct_wanted(&Settings { connect: Target::Proxy, ..on.clone() }));
        assert!(!direct_wanted(&Settings::default()));
    }
    #[test]
    fn both_ports_must_differ() {
        let same = Settings { proxy_port: 10900, direct_port: 10900, ..Settings::default() };
        assert!(validate(&same).is_err());
    }
    #[test]
    fn reads_the_current_format() {
        let s = parse_settings(br#"{"connect":"proxy","proxy_port":10820,"direct_enabled":true,"direct_port":10821}"#).unwrap();
        assert_eq!(s, Settings { connect: Target::Proxy, proxy_port: 10820, direct_enabled: true, direct_port: 10821 });
    }
    #[test]
    fn reads_the_old_single_mode_format() {
        // A direct proxy saved as the mode: the direct option on the same port, the VPN proxy on its default.
        let direct = parse_settings(br#"{"mode":"direct","port":10811}"#).unwrap();
        assert_eq!(direct, Settings { direct_enabled: true, direct_port: 10811, ..Settings::default() });
        let vpn = parse_settings(br#"{"mode":"vpn","port":10812}"#).unwrap();
        assert_eq!(vpn, Settings { proxy_port: 10812, ..Settings::default() });
        let bare = parse_settings(br#"{"port":10813}"#).unwrap();
        assert_eq!(bare, Settings { proxy_port: 10813, ..Settings::default() });
    }
    #[test]
    fn unusable_or_clashing_ports_fall_back_to_defaults() {
        let bad = parse_settings(br#"{"proxy_port":80,"direct_port":99999}"#).unwrap();
        assert_eq!((bad.proxy_port, bad.direct_port), (10809, 10810));
        let clash = parse_settings(br#"{"proxy_port":10900,"direct_port":10900}"#).unwrap();
        assert_ne!(clash.proxy_port, clash.direct_port);
    }
    #[test]
    fn parses_tasklist_pids_and_skips_messages() {
        let out = "\"vpnclient-xray.exe\",\"1234\",\"Console\",\"1\",\"12,345 K\"\r\n\"vpnclient-xray.exe\",\"5678\",\"Console\",\"1\",\"9 K\"\r\n";
        assert_eq!(parse_tasklist_pids(out), vec![1234, 5678]);
        assert!(parse_tasklist_pids("INFO: No tasks are running which match the specified criteria.").is_empty());
    }
    #[test]
    fn picks_first_physical_adapter_and_skips_the_tunnel() {
        let out = "25|VPNClient\n35|Беспроводная сеть\n40|Ethernet 2\n";
        assert_eq!(pick_primary_interface(out, "VPNClient"), Some("Беспроводная сеть".into()));
        assert_eq!(pick_primary_interface("25|VPNClient\n", "VPNClient"), None);
        assert_eq!(pick_primary_interface("garbage\n", "VPNClient"), None);
    }
}
