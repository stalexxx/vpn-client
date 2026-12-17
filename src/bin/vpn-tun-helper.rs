use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream, UdpSocket},
    os::unix::{
        fs::{FileTypeExt, OpenOptionsExt, PermissionsExt},
        net::UnixListener,
        prelude::AsRawFd,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const SOCKET: &str = "/var/run/vpnclient-tun.sock";
#[cfg(target_os = "macos")]
const HELPER_DIR: &str = "/Library/Application Support/VpnClientHelper";
#[cfg(target_os = "linux")]
const HELPER_DIR: &str = "/var/lib/vpnclient-helper";
#[cfg(target_os = "macos")]
const ASSET_DIR: &str = "/Library/PrivilegedHelperTools/vpnclient-assets";
#[cfg(target_os = "linux")]
const ASSET_DIR: &str = "/var/lib/vpnclient-assets";
#[cfg(target_os = "macos")]
const AWG_BIN: &str = "/Library/PrivilegedHelperTools/local.vpn-client.awgsocks";
#[cfg(target_os = "linux")]
const AWG_BIN: &str = "/usr/local/lib/vpnclient/awgsocks";
const HELPER_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Deserialize)]
struct Request {
    action: String,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    relay_link: Option<String>,
    #[serde(default)]
    lines: Option<usize>,
    #[serde(default)]
    filter: Option<String>,
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    bypass: Option<vpn_core::profile::Bypass>,
    #[serde(default)]
    routing: Option<vpn_core::profile::RoutingBlock>,
    #[serde(default)]
    enabled: Option<bool>,
}
#[derive(Clone, Serialize, Deserialize)]
struct LastProfile {
    link: String,
    #[serde(default)]
    relay_link: Option<String>,
    #[serde(default)]
    bypass: vpn_core::profile::Bypass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    routing: Option<vpn_core::profile::RoutingBlock>,
}
#[derive(Serialize)]
struct Response {
    ok: bool,
    connected: bool,
    message: String,
    version: &'static str,
    connectivity_check: bool,
    reality_support: bool,
    hysteria2_support: bool,
    hysteria_chain_support: bool,
    awg_support: bool,
    api_socket: bool,
    vless_tls_support: bool,
    reality_transports_support: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct ProcessRecord {
    pid: u32,
    config_path: String,
    xray_path: String,
    tun_name: String,
    #[serde(default)]
    start_time: String,
}
#[derive(Serialize, Deserialize)]
struct DnsJournal {
    service: String,
    original: Vec<String>,
    applied: Vec<String>,
    #[serde(default)]
    backup: Option<String>,
}
struct Tunnel {
    child: Option<Child>,
    record: ProcessRecord,
}
struct HelperState {
    uid: u32,
    xray: PathBuf,
    active: Option<Tunnel>,
    last: Option<(
        String,
        Option<String>,
        vpn_core::profile::Bypass,
        Option<vpn_core::profile::RoutingBlock>,
    )>,
}

#[derive(Debug, PartialEq, Eq)]
enum DnsRestoreAction {
    RestoreOriginal,
    AlreadyRestored,
    Conflict,
}

fn root_path(name: &str) -> PathBuf {
    Path::new(HELPER_DIR).join(name)
}
fn response(ok: bool, connected: bool, message: impl Into<String>) -> Response {
    Response {
        ok,
        connected,
        message: message.into(),
        version: HELPER_VERSION,
        connectivity_check: true,
        reality_support: true,
        hysteria2_support: true,
        hysteria_chain_support: true,
        awg_support: true,
        api_socket: true,
        vless_tls_support: true,
        reality_transports_support: true,
    }
}
/// Unix socket of Xray's API. The helper directory is root-only (0700) and Xray creates the socket with mode 0600,
/// so only root can reach the services that replace outbounds and routing rules.
fn api_socket() -> PathBuf {
    root_path("api.sock")
}
fn api_listen() -> vpn_core::profile::ApiListen {
    vpn_core::profile::ApiListen::Unix(api_socket().to_string_lossy().into_owned())
}
/// The server address `xray api` expects for a unix socket (the bare path is not accepted).
fn api_server(socket: &Path) -> String {
    format!("unix:{}", socket.display())
}
/// Arguments of `xray api <sub>`: flags first, then the server and the timeout, then positional arguments.
fn xray_api_args(server: &str, sub: &str, flags: &[&str], args: &[&str]) -> Vec<String> {
    ["api", sub]
        .iter()
        .chain(flags)
        .chain(&["-s", server, "-t", "5"])
        .chain(args)
        .map(|a| (*a).to_owned())
        .collect()
}
/// Whether the API socket of a running Xray exists (one started by an older helper has none).
fn api_socket_present() -> bool {
    fs::symlink_metadata(api_socket()).is_ok_and(|m| m.file_type().is_socket())
}
fn xray_stats_args(server: &str) -> Vec<String> {
    vec![
        "api".into(),
        "statsquery".into(),
        "-t".into(),
        "2".into(),
        format!("--server={server}"),
    ]
}
/// Removes the API socket and the lock file Xray keeps beside it. Xray removes both on SIGTERM, but after a crash or
/// SIGKILL they stay behind and the next start fails with "address already in use". Call only when Xray is not running.
fn remove_api_socket() {
    let socket = api_socket();
    let _ = fs::remove_file(&socket);
    let mut lock = socket.into_os_string();
    lock.push(".lock");
    let _ = fs::remove_file(lock);
}
fn process_info(pid: u32) -> Result<Option<(String, String)>, String> {
    let command = Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output()
        .map_err(|e| e.to_string())?;
    if !command.status.success() {
        return Ok(None);
    }
    let command = String::from_utf8(command.stdout)
        .map_err(|_| "Некорректный вывод ps")?
        .trim()
        .to_owned();
    if command.is_empty() {
        return Ok(None);
    }
    let start = Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .output()
        .map_err(|e| e.to_string())?;
    if !start.status.success() {
        return Ok(None);
    }
    let start = String::from_utf8(start.stdout)
        .map_err(|_| "Некорректное время старта процесса")?
        .trim()
        .to_owned();
    if start.is_empty() {
        return Ok(None);
    }
    Ok(Some((command, start)))
}
fn matches_process_info(record: &ProcessRecord, command: &str, start_time: &str) -> bool {
    let command_matches = command.contains(&record.xray_path)
        && command.contains(&record.config_path)
        && command.contains("run -config");
    command_matches && !record.start_time.is_empty() && start_time == record.start_time
}
fn process_matches(record: &ProcessRecord) -> bool {
    process_info(record.pid)
        .map(|info| {
            info.is_some_and(|(command, start_time)| {
                matches_process_info(record, &command, &start_time)
            })
        })
        .unwrap_or(true)
}
fn parse_uid(value: &str) -> Result<u32, String> {
    let uid = value
        .parse::<u32>()
        .map_err(|_| "UID must be a valid unsigned integer")?;
    if uid == 0 {
        return Err("UID must not be root".into());
    }
    Ok(uid)
}
fn read_record() -> Result<Option<ProcessRecord>, String> {
    match fs::read(root_path("process.json")) {
        Ok(b) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|_| "Повреждён журнал VPN-помощника".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
fn write_secure(path: &Path, data: &[u8]) -> Result<(), String> {
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())?;
    f.write_all(data)
        .and_then(|_| f.sync_all())
        .map_err(|e| e.to_string())
}
/// Last successfully connected profile (secret links, root-only 0600). Written on every
/// successful connect/switch, kept across reboots and explicit `stop` so the helper can
/// reconnect automatically at startup. Delete `last-link.json` or turn `autoconnect` off
/// to stop dialling on boot.
fn last_link_path() -> PathBuf {
    root_path("last-link.json")
}
fn autoconnect_path() -> PathBuf {
    root_path("autoconnect")
}
fn load_last_profile() -> Option<LastProfile> {
    let bytes = fs::read(last_link_path()).ok()?;
    let profile: LastProfile = serde_json::from_slice(&bytes).ok()?;
    if profile.link.trim().is_empty() {
        return None;
    }
    Some(profile)
}
fn save_last_profile(
    link: &str,
    relay_link: Option<&str>,
    bypass: &vpn_core::profile::Bypass,
    routing: Option<&vpn_core::profile::RoutingBlock>,
) {
    let profile = LastProfile {
        link: link.to_owned(),
        relay_link: relay_link.map(str::to_owned),
        bypass: bypass.clone(),
        routing: routing.cloned(),
    };
    match serde_json::to_vec(&profile) {
        Ok(bytes) => {
            if let Err(e) = write_secure(&last_link_path(), &bytes) {
                eprintln!("vpn-tun-helper: cannot persist last profile: {e}");
            }
        }
        Err(e) => eprintln!("vpn-tun-helper: cannot encode last profile: {e}"),
    }
}
/// Whether boot-time autoconnect is allowed. Missing file means enabled (connect to the
/// last profile after a reboot with no extra setup); `0`, `off`, `false` or `no` disables it.
fn parse_autoconnect(text: &str) -> bool {
    !matches!(
        text.trim().to_ascii_lowercase().as_str(),
        "0" | "off" | "false" | "no" | "disable" | "disabled"
    )
}
fn autoconnect_enabled() -> bool {
    fs::read_to_string(autoconnect_path())
        .map(|v| parse_autoconnect(&v))
        .unwrap_or(true)
}
fn remember_profile(
    state: &mut HelperState,
    link: &str,
    relay_link: Option<&str>,
    bypass: &vpn_core::profile::Bypass,
    routing: Option<&vpn_core::profile::RoutingBlock>,
) {
    state.last = Some((
        link.to_owned(),
        relay_link.map(str::to_owned),
        bypass.clone(),
        routing.cloned(),
    ));
    save_last_profile(link, relay_link, bypass, routing);
}
#[cfg(target_os = "macos")]
fn read_dns(service: &str) -> Result<Vec<String>, String> {
    let o = Command::new("/usr/sbin/networksetup")
        .args(["-getdnsservers", service])
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!(
            "Не удалось прочитать DNS: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    let text = String::from_utf8(o.stdout).map_err(|_| "Некорректный вывод DNS")?;
    if text
        .to_lowercase()
        .contains("there aren't any dns servers set")
        || text.to_lowercase().contains("no dns servers")
    {
        return Ok(Vec::new());
    }
    text.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse::<std::net::IpAddr>()
                .map(|ip| ip.to_string())
                .map_err(|_| format!("Неизвестный адрес DNS: {s}"))
        })
        .collect()
}
#[cfg(target_os = "linux")]
const RESOLV_CONF: &str = "/etc/resolv.conf";
#[cfg(target_os = "linux")]
fn parse_resolv_conf(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let mut words = line.trim().split_whitespace();
            if words.next() == Some("nameserver") {
                words
                    .next()
                    .and_then(|ip| ip.parse::<std::net::IpAddr>().ok().map(|a| a.to_string()))
            } else {
                None
            }
        })
        .collect()
}
#[cfg(target_os = "linux")]
fn read_dns(_service: &str) -> Result<Vec<String>, String> {
    let text = fs::read_to_string(RESOLV_CONF)
        .map_err(|e| format!("Не удалось прочитать {RESOLV_CONF}: {e}"))?;
    Ok(parse_resolv_conf(&text))
}
/// Exact original of /etc/resolv.conf for byte-identical restoration: `symlink:<target>` or `file\n<raw>`.
#[cfg(target_os = "linux")]
fn resolv_conf_backup() -> Result<String, String> {
    let meta = fs::symlink_metadata(RESOLV_CONF)
        .map_err(|e| format!("Не удалось прочитать {RESOLV_CONF}: {e}"))?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(RESOLV_CONF).map_err(|e| e.to_string())?;
        Ok(format!("symlink:{}", target.to_string_lossy()))
    } else {
        let content = fs::read_to_string(RESOLV_CONF).map_err(|e| e.to_string())?;
        Ok(format!("file\n{content}"))
    }
}
#[cfg(target_os = "macos")]
fn dns_backup() -> Result<Option<String>, String> {
    Ok(None)
}
#[cfg(target_os = "linux")]
fn dns_backup() -> Result<Option<String>, String> {
    resolv_conf_backup().map(Some)
}
#[cfg(target_os = "linux")]
fn write_resolv_conf_text(text: &str) -> Result<(), String> {
    let tmp = Path::new("/etc/resolv.conf.vpnclient-tmp");
    write_secure(tmp, text.as_bytes())?;
    fs::set_permissions(tmp, fs::Permissions::from_mode(0o644)).map_err(|e| e.to_string())?;
    fs::rename(tmp, RESOLV_CONF).map_err(|e| format!("Не удалось записать {RESOLV_CONF}: {e}"))
}
#[cfg(target_os = "linux")]
fn restore_resolv_conf(journal: &DnsJournal) -> Result<(), String> {
    match journal.backup.as_deref() {
        Some(rest) if rest.starts_with("symlink:") => {
            let _ = fs::remove_file(RESOLV_CONF);
            std::os::unix::fs::symlink(&rest["symlink:".len()..], RESOLV_CONF)
                .map_err(|e| format!("Не удалось восстановить {RESOLV_CONF}: {e}"))
        }
        Some(rest) if rest.starts_with("file\n") => write_resolv_conf_text(&rest["file\n".len()..]),
        _ => set_dns(&journal.service, &journal.original),
    }
}
#[cfg(target_os = "macos")]
fn default_route_interface(route_output: &str) -> Result<String, String> {
    route_output
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("interface:")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .ok_or_else(|| "Не удалось определить интерфейс маршрута по умолчанию".into())
}
/// Parses `ip route get 1.1.1.1`: `1.1.1.1 via … dev <iface> …`.
#[cfg(target_os = "linux")]
fn default_route_interface(route_output: &str) -> Result<String, String> {
    let mut words = route_output.split_whitespace();
    while let Some(word) = words.next() {
        if word == "dev" {
            return words
                .next()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| "Не удалось определить интерфейс маршрута по умолчанию".to_owned());
        }
    }
    Err("Не удалось определить интерфейс маршрута по умолчанию".into())
}
/// Output of the system's "which interface reaches 1.1.1.1" query.
fn route_get_output() -> Result<String, String> {
    #[cfg(target_os = "macos")]
    let output = Command::new("/sbin/route")
        .args(["-n", "get", "1.1.1.1"])
        .output()
        .map_err(|e| e.to_string())?;
    #[cfg(target_os = "linux")]
    let output = Command::new("/usr/sbin/ip")
        .args(["route", "get", "1.1.1.1"])
        .output()
        .or_else(|_| {
            Command::new("ip")
                .args(["route", "get", "1.1.1.1"])
                .output()
        })
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("Не удалось проверить маршрут до 1.1.1.1".into());
    }
    String::from_utf8(output.stdout).map_err(|_| "Некорректный вывод route".into())
}
#[cfg(target_os = "macos")]
fn service_for_interface(interface: &str, service_order: &str) -> Result<String, String> {
    let mut service = None;
    for line in service_order.lines().map(str::trim) {
        if !line.starts_with('(') {
            continue;
        }
        if let Some((prefix, detail)) = line.split_once(") ") {
            if prefix[1..].chars().all(|c| c.is_ascii_digit()) {
                service = Some(detail.trim_start_matches('*').trim().to_owned());
                continue;
            }
        }
        let device = line
            .split_once("Device:")
            .map(|(_, value)| value.split([',', ')']).next().unwrap_or("").trim());
        if line.contains("Hardware Port:") && device == Some(interface) {
            return service
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Не найдено имя сетевой службы для интерфейса".into());
        }
    }
    Err(format!(
        "Для интерфейса {interface} не найдена сетевая служба macOS"
    ))
}
#[cfg(target_os = "macos")]
struct OrderedService {
    name: String,
    disabled: bool,
    device: String,
}
#[cfg(target_os = "macos")]
fn parse_service_order(text: &str) -> Vec<OrderedService> {
    let mut out = Vec::new();
    let mut pending: Option<(bool, String)> = None;
    for line in text.lines().map(str::trim) {
        if !line.starts_with('(') {
            continue;
        }
        if let Some((prefix, detail)) = line.split_once(") ") {
            if prefix[1..].chars().all(|c| c.is_ascii_digit()) {
                let raw = detail.trim();
                pending = Some((
                    raw.starts_with('*'),
                    raw.trim_start_matches('*').trim().to_owned(),
                ));
                continue;
            }
        }
        if line.contains("Hardware Port:") {
            if let Some((disabled, name)) = pending.take() {
                let device = line
                    .split_once("Device:")
                    .map(|(_, value)| value.split([',', ')']).next().unwrap_or("").trim())
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if !name.is_empty() {
                    out.push(OrderedService {
                        name,
                        disabled,
                        device,
                    });
                }
            }
        }
    }
    out
}
#[cfg(target_os = "macos")]
fn is_tunnel_device(device: &str) -> bool {
    ["utun", "ppp", "gif", "stf", "ipsec", "tap", "tun"]
        .iter()
        .any(|p| device == *p || device.starts_with(*p))
}
#[cfg(target_os = "macos")]
fn live_physical_services(
    service_order: &str,
    is_live: impl Fn(&str) -> bool,
) -> Vec<OrderedService> {
    parse_service_order(service_order)
        .into_iter()
        .filter(|s| {
            !s.disabled
                && !s.device.is_empty()
                && !is_tunnel_device(&s.device)
                && is_live(&s.device)
        })
        .collect()
}
#[cfg(target_os = "macos")]
fn fallback_physical_service(
    service_order: &str,
    is_live: impl Fn(&str) -> bool,
) -> Option<String> {
    live_physical_services(service_order, is_live)
        .into_iter()
        .next()
        .map(|s| s.name)
}
#[cfg(target_os = "macos")]
fn resolve_active_service(
    interface: &str,
    service_order: &str,
    is_live: impl Fn(&str) -> bool,
) -> Result<String, String> {
    if !is_tunnel_device(interface) {
        if let Ok(service) = service_for_interface(interface, service_order) {
            return Ok(service);
        }
    }
    fallback_physical_service(service_order, is_live).ok_or_else(|| {
        format!(
            "Маршрут по умолчанию ведёт в туннель {interface}, \
             активная физическая служба не найдена: отключите VPN/туннель и повторите"
        )
    })
}
#[cfg(target_os = "macos")]
fn ifconfig_is_live(device: &str) -> bool {
    let active = match Command::new("/sbin/ifconfig").arg(device).output() {
        Ok(o) => {
            o.status.success() && String::from_utf8_lossy(&o.stdout).contains("status: active")
        }
        Err(_) => false,
    };
    if !active {
        return false;
    }
    // A link can be active without an IPv4 gateway. Ask the kernel for a scoped
    // route so an unrelated connected interface is not chosen just by order.
    let Ok(route) = Command::new("/sbin/route")
        .args(["-n", "get", "-ifscope", device, "1.1.1.1"])
        .output()
    else {
        return false;
    };
    if !route.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&route.stdout);
    default_route_interface(&text).ok().as_deref() == Some(device)
        && text.lines().any(|line| {
            line.trim()
                .strip_prefix("gateway:")
                .is_some_and(|gateway| gateway.trim().parse::<std::net::Ipv4Addr>().is_ok())
        })
}
#[cfg(target_os = "macos")]
fn active_network_service() -> Result<String, String> {
    let route = Command::new("/sbin/route")
        .args(["-n", "get", "default"])
        .output()
        .map_err(|e| e.to_string())?;
    if !route.status.success() {
        return Err(format!(
            "Не удалось прочитать маршрут по умолчанию: {}",
            String::from_utf8_lossy(&route.stderr).trim()
        ));
    }
    let interface = default_route_interface(
        &String::from_utf8(route.stdout).map_err(|_| "Некорректный вывод route")?,
    )?;
    let order = Command::new("/usr/sbin/networksetup")
        .arg("-listnetworkserviceorder")
        .output()
        .map_err(|e| e.to_string())?;
    if !order.status.success() {
        return Err(format!(
            "Не удалось прочитать сетевые службы: {}",
            String::from_utf8_lossy(&order.stderr).trim()
        ));
    }
    let text = String::from_utf8(order.stdout).map_err(|_| "Некорректный список сетевых служб")?;
    resolve_active_service(&interface, &text, ifconfig_is_live)
}
/// Linux has no per-service DNS: the journal label is the file we manage.
#[cfg(target_os = "linux")]
fn active_network_service() -> Result<String, String> {
    Ok("resolv.conf".to_owned())
}
#[cfg(target_os = "macos")]
fn set_dns(service: &str, values: &[String]) -> Result<(), String> {
    let mut c = Command::new("/usr/sbin/networksetup");
    c.arg("-setdnsservers").arg(service);
    if values.is_empty() {
        c.arg("Empty");
    } else {
        c.args(values);
    }
    let o = c.output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!(
            "Не удалось настроить DNS: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(())
}
#[cfg(target_os = "linux")]
fn set_dns(_service: &str, values: &[String]) -> Result<(), String> {
    let mut text = String::from("# Managed by vpn-tun-helper; restored on disconnect.\n");
    for v in values {
        text.push_str(&format!("nameserver {v}\n"));
    }
    write_resolv_conf_text(&text)
}
fn dns_restore_action(current: &[String], journal: &DnsJournal) -> DnsRestoreAction {
    if current == journal.applied {
        DnsRestoreAction::RestoreOriginal
    } else if current == journal.original {
        DnsRestoreAction::AlreadyRestored
    } else {
        DnsRestoreAction::Conflict
    }
}
fn restore_dns_transaction(
    journal: &DnsJournal,
    mut read: impl FnMut() -> Result<Vec<String>, String>,
    mut set: impl FnMut(&[String]) -> Result<(), String>,
    mut remove_journal: impl FnMut() -> Result<(), String>,
) -> Result<(), String> {
    match dns_restore_action(&read()?, journal) {
        DnsRestoreAction::RestoreOriginal => set(&journal.original)?,
        DnsRestoreAction::AlreadyRestored => {}
        DnsRestoreAction::Conflict => {
            return Err(
                "DNS менялся во время VPN; настройки не перезаписаны, журнал оставлен.".into(),
            )
        }
    }
    if read()? != journal.original {
        return Err("Не удалось подтвердить восстановление DNS; журнал оставлен.".into());
    }
    remove_journal()
}
/// Pure rendering of a DNS-conflict snapshot: which service/journal saw what, plus the raw
/// on-disk state (`symlink:<target>` or `file\n<bytes>` on Linux, empty on macOS).
fn conflict_snapshot_text(journal: &DnsJournal, current: &[String], raw: &str) -> String {
    format!(
        "service={}\noriginal={:?}\napplied={:?}\ncurrent={:?}\n---\n{raw}",
        journal.service, journal.original, journal.applied, current
    )
}
/// Raw current on-disk DNS state for the snapshot. Linux mirrors the `backup` encoding of
/// `resolv_conf_backup` without changing anything; macOS keeps only the server list above.
#[cfg(target_os = "linux")]
fn conflict_raw_state() -> Result<String, String> {
    resolv_conf_backup()
}
#[cfg(target_os = "macos")]
fn conflict_raw_state() -> Result<String, String> {
    Ok(String::new())
}
/// Persists what a conflicting third party (e.g. Tailscale, NetworkManager, DHCP) left behind,
/// so the forced restore below never silently destroys it. Fails loudly: the journal stays.
fn write_conflict_snapshot(journal: &DnsJournal, current: &[String]) -> Result<PathBuf, String> {
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = root_path(&format!("dns.conflict-{now_secs}"));
    let text = conflict_snapshot_text(journal, current, &conflict_raw_state()?);
    write_secure(&path, text.as_bytes())?;
    Ok(path)
}
fn restore_dns() -> Result<(), String> {
    let path = root_path("dns.json");
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    let journal: DnsJournal =
        serde_json::from_slice(&bytes).map_err(|_| "Повреждён журнал восстановления DNS")?;
    #[cfg(target_os = "macos")]
    if read_dns(&journal.service).is_err() && !network_service_exists(&journal.service)? {
        // A deleted service has no DNS settings left to restore.
        return fs::remove_file(&path).map_err(|e| e.to_string());
    }
    // A third party (Tailscale, NetworkManager, DHCP) rewrote DNS mid-VPN. Failing here bricks
    // the machine: the tunnel is already down while DNS stays pinned elsewhere, and the kept
    // journal blocks every later connect too. Snapshot the foreign state, force-restore ours.
    let current = read_dns(&journal.service)?;
    if dns_restore_action(&current, &journal) == DnsRestoreAction::Conflict {
        let snapshot = write_conflict_snapshot(&journal, &current)?;
        #[cfg(target_os = "macos")]
        set_dns(&journal.service, &journal.original)?;
        #[cfg(target_os = "linux")]
        restore_resolv_conf(&journal)?;
        if read_dns(&journal.service)? != journal.original {
            return Err("Не удалось подтвердить восстановление DNS; журнал оставлен.".into());
        }
        fs::remove_file(&path).map_err(|e| e.to_string())?;
        eprintln!(
            "DNS менялся во время VPN; чужие настройки сохранены в {}, оригинал восстановлен.",
            snapshot.display()
        );
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    let set = |servers: &[String]| set_dns(&journal.service, servers);
    #[cfg(target_os = "linux")]
    let set = |_: &[String]| restore_resolv_conf(&journal);
    restore_dns_transaction(
        &journal,
        || read_dns(&journal.service),
        set,
        || fs::remove_file(&path).map_err(|e| e.to_string()),
    )
}
#[cfg(target_os = "macos")]
fn network_service_exists(service: &str) -> Result<bool, String> {
    let output = Command::new("/usr/sbin/networksetup")
        .arg("-listallnetworkservices")
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("Не удалось проверить список сетевых служб; журнал DNS оставлен".into());
    }
    let text = String::from_utf8(output.stdout).map_err(|_| "Некорректный список сетевых служб")?;
    parse_network_service_exists(service, &text)
}
#[cfg(target_os = "macos")]
fn parse_network_service_exists(service: &str, text: &str) -> Result<bool, String> {
    let mut lines = text.lines();
    let header = lines
        .next()
        .ok_or("Пустой список сетевых служб; журнал DNS оставлен")?;
    if !header.contains("asterisk") {
        return Err("Неизвестный формат списка сетевых служб; журнал DNS оставлен".into());
    }
    Ok(lines.any(|line| line.trim().trim_start_matches('*') == service))
}
#[cfg(target_os = "macos")]
fn interface_exists(name: &str) -> bool {
    Command::new("/sbin/ifconfig")
        .arg(name)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
#[cfg(target_os = "linux")]
fn interface_exists(name: &str) -> bool {
    Path::new("/sys/class/net").join(name).exists()
}
#[cfg(target_os = "macos")]
fn choose_tun() -> Result<String, String> {
    for i in 10..=1024 {
        let name = format!("utun{i}");
        if !interface_exists(&name) {
            return Ok(name);
        }
    }
    Err("Не найден свободный интерфейс utun".into())
}
#[cfg(target_os = "linux")]
fn choose_tun() -> Result<String, String> {
    for i in 0..64 {
        let name = format!("vpntun{i}");
        if !interface_exists(&name) {
            return Ok(name);
        }
    }
    Err("Не найден свободный интерфейс vpntun".into())
}
fn xray_log() -> PathBuf {
    root_path("xray.log")
}
/// Diagnostic log level, chosen over MCP/UI and applied at the next connection.
fn verbose_log() -> bool {
    fs::read_to_string(root_path("log-level"))
        .map(|v| v.trim() == "info")
        .unwrap_or(false)
}
/// Sum the per-outbound counters from `xray api statsquery` into {direct, vpn} totals.
fn parse_stats(json_text: &str) -> Result<serde_json::Value, String> {
    let value: serde_json::Value = serde_json::from_str(json_text)
        .map_err(|_| "Некорректный ответ статистики Xray".to_owned())?;
    let mut totals = [[0u64; 2]; 2]; // [direct, vpn] x [up, down]
    for item in value["stat"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let (Some(name), amount) = (item["name"].as_str(), item["value"].as_u64().unwrap_or(0))
        else {
            continue;
        };
        let parts: Vec<&str> = name.split(">>>").collect();
        if parts.len() != 4 || parts[0] != "outbound" || parts[2] != "traffic" {
            continue;
        }
        let row = match parts[1] {
            "direct" => 0,
            "vpn-out" => 1,
            _ => continue,
        };
        let col = match parts[3] {
            "uplink" => 0,
            "downlink" => 1,
            _ => continue,
        };
        totals[row][col] += amount;
    }
    let ts_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Ok(
        serde_json::json!({"direct":{"up":totals[0][0],"down":totals[0][1]},"vpn":{"up":totals[1][0],"down":totals[1][1]},"ts_ms":ts_ms}),
    )
}
fn tail_log(text: &str, lines: usize, filter: Option<&str>) -> String {
    let mut picked: Vec<&str> = text
        .lines()
        .filter(|l| filter.is_none_or(|f| l.contains(f)))
        .collect();
    if picked.len() > lines {
        picked.drain(..picked.len() - lines);
    }
    let mut out = picked.join("\n");
    if out.len() > 8000 {
        let mut cut = out.len() - 8000;
        while !out.is_char_boundary(cut) {
            cut += 1;
        }
        out = out[cut..].to_owned();
    }
    out
}
fn terminate_child(child: &mut Child) -> Result<(), String> {
    if child.try_wait().ok().flatten().is_some() {
        return Ok(());
    }
    if unsafe { libc::kill(child.id() as i32, libc::SIGTERM) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(format!("Не удалось остановить Xray: {error}"));
        }
    }
    for _ in 0..20 {
        if child.try_wait().ok().flatten().is_some() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    if unsafe { libc::kill(child.id() as i32, libc::SIGKILL) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(format!("Не удалось завершить Xray: {error}"));
        }
    }
    child
        .wait()
        .map(|_| ())
        .map_err(|e| format!("Не удалось дождаться завершения Xray: {e}"))
}
fn rollback_start(child: Option<&mut Child>, config_path: &Path) -> Result<(), String> {
    if let Some(child) = child {
        terminate_child(child)?;
    }
    kill_awg();
    let _ = fs::remove_file(root_path("process.json"));
    let _ = fs::remove_file(config_path);
    remove_api_socket();
    restore_dns()
}
fn append_rollback_error(error: String, rollback: Result<(), String>) -> String {
    match rollback {
        Ok(()) => error,
        Err(e) => format!("{error}; не удалось полностью восстановить сеть: {e}"),
    }
}
fn probe_decision(dns: Option<bool>, tcp: Option<bool>) -> Option<bool> {
    if dns == Some(true) || tcp == Some(true) {
        Some(true)
    } else if dns == Some(false) && tcp == Some(false) {
        Some(false)
    } else {
        None
    }
}
fn dns_probe(timeout: Duration) -> bool {
    let result = || -> std::io::Result<bool> {
        let socket = UdpSocket::bind("0.0.0.0:0")?;
        socket.set_read_timeout(Some(timeout))?;
        socket.set_write_timeout(Some(timeout))?;
        socket.connect("1.1.1.1:53")?;
        // A query for example.com; the fixed identifier is checked in the reply.
        let query: [u8; 29] = [
            0x56, 0x50, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 7, b'e', b'x',
            b'a', b'm', b'p', b'l', b'e', 3, b'c', b'o', b'm', 0, 0, 1, 0, 1,
        ];
        socket.send(&query)?;
        let mut reply = [0u8; 512];
        let len = socket.recv(&mut reply)?;
        Ok(len >= 12 && reply[0..2] == query[0..2] && reply[2] & 0x80 != 0 && reply[3] & 0x0f == 0)
    };
    result().unwrap_or(false)
}
// A bare connect() can succeed against the local TUN stack, so require response bytes from the far side.
fn tcp_probe(timeout: Duration) -> bool {
    let result = || -> std::io::Result<bool> {
        let target = SocketAddr::from(([1, 1, 1, 1], 80));
        let mut stream = TcpStream::connect_timeout(&target, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.write_all(b"HEAD / HTTP/1.0\r\nHost: 1.1.1.1\r\nConnection: close\r\n\r\n")?;
        let mut reply = [0u8; 16];
        let len = stream.read(&mut reply)?;
        Ok(reply[..len].starts_with(b"HTTP/"))
    };
    result().unwrap_or(false)
}
fn route_uses_tun(tun: &str) -> Result<bool, String> {
    Ok(default_route_interface(&route_get_output()?)? == tun)
}
fn verify_tunnel_connectivity(tun: &str) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let failure = "VPN запущен, но трафик через сервер не проходит: DNS и TCP недоступны.";
    match route_uses_tun(tun) {
        Ok(true) => {}
        Ok(false) => return Err("VPN запущен, но маршрут до 1.1.1.1 не проходит через TUN.".into()),
        Err(e) => {
            return Err(format!(
                "VPN запущен, но не удалось проверить маршрут через TUN: {e}"
            ))
        }
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(failure.into());
    }
    let (sender, receiver) = mpsc::channel();
    let dns_sender = sender.clone();
    thread::spawn(move || {
        let _ = dns_sender.send((true, dns_probe(remaining)));
    });
    thread::spawn(move || {
        let _ = sender.send((false, tcp_probe(remaining)));
    });
    let (mut dns, mut tcp) = (None, None);
    loop {
        match probe_decision(dns, tcp) {
            Some(true) => {
                return match route_uses_tun(tun) {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(
                        "VPN запущен, но маршрут до 1.1.1.1 больше не проходит через TUN.".into(),
                    ),
                    Err(e) => Err(format!(
                        "VPN запущен, но не удалось проверить маршрут через TUN: {e}"
                    )),
                }
            }
            Some(false) => return Err(failure.into()),
            None => {}
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(failure.into());
        }
        match receiver.recv_timeout(remaining) {
            Ok((true, ok)) => dns = Some(ok),
            Ok((false, ok)) => tcp = Some(ok),
            Err(_) => return Err(failure.into()),
        }
    }
}
/// A running embedded AmneziaWG client: its loopback SOCKS port and the credentials generated for this run.
struct AwgProc {
    child: Child,
    port: u16,
    user: String,
    pass: String,
}
impl AwgProc {
    fn link(&self) -> String {
        socks_link(&self.user, &self.pass, self.port)
    }
}
const AWG_LOG_MAX: u64 = 1024 * 1024;
const AWG_READY_TIMEOUT: Duration = Duration::from_secs(10);
/// The only line the client prints to stdout: `READY <port>`, the port it actually listens on.
fn parse_ready_line(line: &str) -> Option<u16> {
    line.trim_end_matches(['\r', '\n'])
        .strip_prefix("READY ")?
        .parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
}
fn hex_string(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
/// Random SOCKS login and password for one client run (16 bytes each, hex).
fn random_socks_credentials() -> Result<(String, String), String> {
    let mut raw = [0u8; 32];
    vpn_core::compat::random_bytes(&mut raw)?;
    Ok((hex_string(&raw[..16]), hex_string(&raw[16..])))
}
/// Opens a log for appending (a previous client may still be writing to it); one grown past `max` is emptied first.
fn open_append_log(path: &Path, max: u64) -> Result<fs::File, String> {
    if fs::metadata(path).is_ok_and(|m| m.len() > max) {
        OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)
            .map_err(|e| e.to_string())?;
    }
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())
}
/// Waits for the `READY <port>` line on the client's stdout: fails when the client exits, prints something else or
/// stays silent for `timeout`.
fn wait_ready(
    child: &mut Child,
    stdout: impl Read + Send + 'static,
    timeout: Duration,
) -> Result<u16, String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stdout.take(64)).read_line(&mut line);
        let _ = sender.send(line);
    });
    let deadline = Instant::now() + timeout;
    let exited = |status: std::process::ExitStatus| {
        let log = fs::read_to_string(root_path("awg.log")).unwrap_or_default();
        format!(
            "Клиент AmneziaWG завершился ({status}): {}",
            log.lines().last().unwrap_or("нет сообщения")
        )
    };
    loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                return match parse_ready_line(&line) {
                    Some(port) => Ok(port),
                    // EOF without the line: the client is exiting; give it a moment so that its message can be reported.
                    None if line.is_empty() => {
                        thread::sleep(Duration::from_millis(200));
                        Err(child
                            .try_wait()
                            .ok()
                            .flatten()
                            .map(exited)
                            .unwrap_or_else(|| "Клиент AmneziaWG не сообщил порт".to_owned()))
                    }
                    None => Err("Клиент AmneziaWG вернул неожиданный ответ".to_owned()),
                };
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("Клиент AmneziaWG не сообщил порт".to_owned())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(exited(status));
        }
        if Instant::now() >= deadline {
            return Err("Клиент AmneziaWG не запустился за 10 секунд".to_owned());
        }
    }
}
static AWG_ACTIVE: Mutex<Option<AwgProc>> = Mutex::new(None);
/// Physical interface seen before the tunnel came up (the default route points into the TUN afterwards).
static PHYS_IFACE: Mutex<Option<String>> = Mutex::new(None);
#[cfg(target_os = "macos")]
fn is_tun_interface(name: &str) -> bool {
    is_tunnel_device(name)
}
#[cfg(target_os = "linux")]
fn is_tun_interface(name: &str) -> bool {
    name.starts_with("tun") || name.starts_with("vpn")
}
fn remember_physical_interface() -> Result<String, String> {
    match route_get_output()
        .ok()
        .and_then(|o| default_route_interface(&o).ok())
    {
        Some(iface) if !is_tun_interface(&iface) => {
            if let Ok(mut g) = PHYS_IFACE.lock() {
                *g = Some(iface.clone());
            }
            Ok(iface)
        }
        _ => {
            // Default уже ушёл в туннель (чужой VPN/exit node): ищем первую живую физику,
            // как в DNS-fallback; на macOS старый кеш не подтверждает доступность сети.
            if let Some(device) = physical_fallback_device() {
                if let Ok(mut g) = PHYS_IFACE.lock() {
                    *g = Some(device.clone());
                }
                return Ok(device);
            }
            #[cfg(target_os = "linux")]
            if let Some(iface) = PHYS_IFACE.lock().ok().and_then(|g| g.clone()) {
                return Ok(iface);
            }
            Err("Маршрут по умолчанию ведёт в другой туннель или физическая сеть недоступна: отключите VPN/туннель и повторите.".to_owned())
        }
    }
}
/// Первая живая физическая служба из порядка networksetup (только macOS; на Linux TunHelper этой веткой не пользуется).
#[cfg(target_os = "macos")]
fn physical_fallback_device() -> Option<String> {
    let order = Command::new("/usr/sbin/networksetup")
        .arg("-listnetworkserviceorder")
        .output()
        .ok()?;
    if !order.status.success() {
        return None;
    }
    let text = String::from_utf8(order.stdout).ok()?;
    live_physical_services(&text, ifconfig_is_live)
        .into_iter()
        .next()
        .map(|s| s.device)
}
#[cfg(target_os = "linux")]
fn physical_fallback_device() -> Option<String> {
    None
}
/// Stops the active embedded AmneziaWG client (and removes its files), also one left over by a previous helper process.
fn kill_awg() {
    let active = AWG_ACTIVE.lock().ok().and_then(|mut g| g.take());
    if let Some(mut a) = active {
        let _ = terminate_child(&mut a.child);
    } else if let Some(pid) = fs::read_to_string(root_path("awg.pid"))
        .ok()
        .and_then(|v| v.trim().parse::<u32>().ok())
    {
        if process_info(pid)
            .ok()
            .flatten()
            .is_some_and(|(command, _)| command.contains(AWG_BIN))
        {
            unsafe {
                libc::kill(pid as i32, libc::SIGTERM);
            }
            thread::sleep(Duration::from_millis(300));
            if process_info(pid)
                .ok()
                .flatten()
                .is_some_and(|(command, _)| command.contains(AWG_BIN))
            {
                unsafe {
                    libc::kill(pid as i32, libc::SIGKILL);
                }
            }
        }
    }
    let _ = fs::remove_file(root_path("awg.pid"));
}
/// Spawns the AmneziaWG client of an `awg://` profile as a loopback SOCKS5 proxy whose UDP sockets are pinned to the
/// physical interface (so the tunnel to the server never enters our own TUN). Does not touch the active one.
fn spawn_awg(link: &str) -> Result<AwgProc, String> {
    let conf = vpn_core::awglink::link_to_conf(link)?;
    let iface = remember_physical_interface()?;
    let (user, pass) = random_socks_credentials()?;
    let log = open_append_log(&root_path("awg.log"), AWG_LOG_MAX)?;
    // The client picks the port itself (no bind-and-release race) and gets the configuration over stdin, so the
    // private key never reaches the disk; the SOCKS credentials keep other local processes out of the proxy.
    let mut child = Command::new(AWG_BIN)
        .arg("-")
        .arg("127.0.0.1:0")
        .env("AWG_BIND_IFACE", &iface)
        .env("AWG_SOCKS_USER", &user)
        .env("AWG_SOCKS_PASS", &pass)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log))
        .spawn()
        .map_err(|e| format!("Не удалось запустить клиент AmneziaWG: {e}"))?;
    // Dropping the handle closes stdin: the client reads the configuration until EOF. A failed write means it is
    // already gone, which `wait_ready` reports with its last log line.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(conf.as_bytes());
    }
    let result = match child.stdout.take() {
        Some(stdout) => wait_ready(&mut child, stdout, AWG_READY_TIMEOUT),
        None => Err("Не удалось запустить клиент AmneziaWG".to_owned()),
    };
    match result {
        Ok(port) => Ok(AwgProc {
            child,
            port,
            user,
            pass,
        }),
        Err(e) => {
            let _ = terminate_child(&mut child);
            Err(e)
        }
    }
}
/// Makes `new` the active client and stops the previous one.
fn commit_awg(new: AwgProc) {
    let _ = write_secure(&root_path("awg.pid"), new.child.id().to_string().as_bytes());
    let old = AWG_ACTIVE.lock().ok().and_then(|mut g| g.replace(new));
    if let Some(mut o) = old {
        let _ = terminate_child(&mut o.child);
    }
}
fn active_awg_link() -> Option<String> {
    AWG_ACTIVE
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(AwgProc::link))
}
fn socks_link(user: &str, pass: &str, port: u16) -> String {
    format!("socks5://{user}:{pass}@127.0.0.1:{port}")
}
fn tunnel_running(state: &HelperState) -> bool {
    state
        .active
        .as_ref()
        .is_some_and(|t| process_matches(&t.record))
        || read_record()
            .ok()
            .flatten()
            .is_some_and(|r| process_matches(&r))
}
fn start(
    state: &mut HelperState,
    link: &str,
    relay_link: Option<&str>,
    bypass: &vpn_core::profile::Bypass,
    routing: Option<&vpn_core::profile::RoutingBlock>,
    hot: bool,
) -> Result<String, String> {
    if tunnel_running(state) {
        return Ok("VPN уже подключён через TUN.".into());
    }
    let _ = remember_physical_interface();
    if !link.starts_with(vpn_core::awglink::SCHEME) {
        return start_tunnel(state, link, relay_link, bypass, routing, hot);
    }
    kill_awg();
    let awg = spawn_awg(link)?;
    let socks = awg.link();
    commit_awg(awg);
    match start_tunnel(state, &socks, None, bypass, routing, hot) {
        Ok(m) => Ok(m),
        Err(e) => {
            kill_awg();
            Err(e)
        }
    }
}
/// `hot`: DNS is already pinned by the previous tunnel (kept by `stop(.., true)`), so it is neither restored nor re-journaled.
fn start_tunnel(
    state: &mut HelperState,
    link: &str,
    relay_link: Option<&str>,
    bypass: &vpn_core::profile::Bypass,
    routing: Option<&vpn_core::profile::RoutingBlock>,
    hot: bool,
) -> Result<String, String> {
    if let Some(t) = state.active.as_ref() {
        if process_matches(&t.record) {
            return Ok("VPN уже подключён через TUN.".into());
        }
    }
    if let Some(mut old) = state.active.take() {
        if let Some(child) = old.child.as_mut() {
            let _ = child.try_wait();
        }
    }
    if let Some(record) = read_record()? {
        if process_matches(&record) {
            return Ok("VPN уже подключён через TUN.".into());
        }
        let _ = fs::remove_file(root_path("process.json"));
    }
    if !hot {
        restore_dns()?;
    }
    let _ = fs::remove_file(root_path("config.json"));
    let tun = choose_tun()?;
    let config = vpn_core::profile::vless_tun_config_with_routing(
        link,
        &tun,
        relay_link,
        verbose_log(),
        Some(&api_listen()),
        bypass,
        routing,
    )?;
    let config_path = root_path("config.json");
    write_secure(&config_path, config.to_string().as_bytes())?;
    // No Xray of ours is running here; a socket left by a killed one would make the new one fail to bind.
    remove_api_socket();
    let check = Command::new(&state.xray)
        .env("XRAY_LOCATION_ASSET", ASSET_DIR)
        .args(["run", "-test", "-config"])
        .arg(&config_path)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;
    remove_api_socket();
    if !check.status.success() {
        let _ = fs::remove_file(&config_path);
        return Err(format!(
            "Xray отклонил TUN-конфигурацию: {}",
            String::from_utf8_lossy(&check.stderr).trim()
        ));
    }
    if !hot {
        let service = active_network_service()?;
        let original = read_dns(&service)?;
        let applied = vec!["1.1.1.1".to_owned(), "1.0.0.1".to_owned()];
        let journal = DnsJournal {
            service,
            original,
            applied: applied.clone(),
            backup: dns_backup()?,
        };
        write_secure(
            &root_path("dns.json"),
            &serde_json::to_vec(&journal).map_err(|e| e.to_string())?,
        )?;
        if let Err(e) = set_dns(&journal.service, &applied) {
            return Err(append_rollback_error(e, rollback_start(None, &config_path)));
        }
    }
    let log = match OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(xray_log())
    {
        Ok(file) => file,
        Err(e) => {
            return Err(append_rollback_error(
                e.to_string(),
                rollback_start(None, &config_path),
            ))
        }
    };
    let log_err = match log.try_clone() {
        Ok(file) => file,
        Err(e) => {
            return Err(append_rollback_error(
                e.to_string(),
                rollback_start(None, &config_path),
            ))
        }
    };
    let child = match Command::new(&state.xray)
        .env("XRAY_LOCATION_ASSET", ASSET_DIR)
        .args(["run", "-config"])
        .arg(&config_path)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err))
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            return Err(append_rollback_error(
                e.to_string(),
                rollback_start(None, &config_path),
            ))
        }
    };
    let mut child = child;
    let start_time = match process_info(child.id()) {
        Ok(Some((_, start))) => start,
        Ok(None) => {
            let error = "Не удалось прочитать PID и время старта Xray".to_owned();
            return Err(append_rollback_error(
                error,
                rollback_start(Some(&mut child), &config_path),
            ));
        }
        Err(e) => {
            return Err(append_rollback_error(
                e,
                rollback_start(Some(&mut child), &config_path),
            ))
        }
    };
    let record = ProcessRecord {
        pid: child.id(),
        config_path: config_path.to_string_lossy().into_owned(),
        xray_path: state.xray.to_string_lossy().into_owned(),
        tun_name: tun.clone(),
        start_time,
    };
    let record_bytes = match serde_json::to_vec(&record) {
        Ok(bytes) => bytes,
        Err(e) => {
            return Err(append_rollback_error(
                e.to_string(),
                rollback_start(Some(&mut child), &config_path),
            ))
        }
    };
    if let Err(e) = write_secure(&root_path("process.json"), &record_bytes) {
        return Err(append_rollback_error(
            e,
            rollback_start(Some(&mut child), &config_path),
        ));
    }
    let mut ready = false;
    let mut startup_error = None;
    for _ in 0..100 {
        match child.try_wait() {
            Ok(Some(status)) => {
                startup_error = Some(format!("Xray завершился при запуске ({status})"));
                break;
            }
            Ok(None) => {}
            Err(e) => {
                startup_error = Some(format!("Не удалось проверить процесс Xray: {e}"));
                break;
            }
        }
        if interface_exists(&tun) {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if !ready {
        let log = fs::read_to_string(xray_log()).unwrap_or_default();
        let reason = startup_error.unwrap_or_else(|| {
            format!(
                "Xray не поднял TUN: {}",
                log.lines().last().unwrap_or("нет сообщения журнала")
            )
        });
        return Err(append_rollback_error(
            reason,
            rollback_start(Some(&mut child), &config_path),
        ));
    }
    if let Err(error) = verify_tunnel_connectivity(&tun) {
        return Err(append_rollback_error(
            error,
            rollback_start(Some(&mut child), &config_path),
        ));
    }
    match child.try_wait() {
        Ok(None) => {}
        Ok(Some(status)) => {
            return Err(append_rollback_error(
                format!("Xray завершился во время проверки VPN ({status})"),
                rollback_start(Some(&mut child), &config_path),
            ))
        }
        Err(e) => {
            return Err(append_rollback_error(
                format!("Не удалось проверить процесс Xray: {e}"),
                rollback_start(Some(&mut child), &config_path),
            ))
        }
    }
    state.active = Some(Tunnel {
        child: Some(child),
        record: record.clone(),
    });
    Ok(format!(
        "VPN подключён через {tun}; системный трафик направлен в TUN."
    ))
}
/// `keep_dns`: stop only Xray and leave the pinned DNS in place (used by a hot profile switch).
fn stop(state: &mut HelperState, keep_dns: bool) -> Result<(), String> {
    let mut tunnel = state.active.take();
    let record = match tunnel.as_ref() {
        Some(t) => Some(t.record.clone()),
        None => read_record()?,
    };
    let Some(record) = record else {
        kill_awg();
        if !keep_dns {
            restore_dns()?;
        }
        let _ = fs::remove_file(root_path("config.json"));
        remove_api_socket();
        return Ok(());
    };
    if let Some(child) = tunnel.as_mut().and_then(|t| t.child.as_mut()) {
        terminate_child(child)?;
    } else if process_matches(&record) {
        unsafe {
            libc::kill(record.pid as i32, libc::SIGTERM);
        }
        for _ in 0..100 {
            if !process_matches(&record) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if process_matches(&record) {
            unsafe {
                libc::kill(record.pid as i32, libc::SIGKILL);
            }
            return Err("Xray не завершился; журнал сохранён.".into());
        }
    }
    if let Some(mut t) = tunnel {
        if let Some(child) = t.child.as_mut() {
            let _ = child.wait();
        }
    }
    kill_awg();
    let _ = fs::remove_file(root_path("process.json"));
    let _ = fs::remove_file(root_path("config.json"));
    remove_api_socket();
    if !keep_dns {
        restore_dns()?;
    }
    Ok(())
}
/// Seamless profile change: restart Xray with the new profile while DNS stays pinned (no restore/re-apply flicker).
/// If the new profile fails, the previous one is brought back with a normal start.
fn switch(
    state: &mut HelperState,
    link: &str,
    relay_link: Option<&str>,
    bypass: &vpn_core::profile::Bypass,
    routing: Option<&vpn_core::profile::RoutingBlock>,
) -> Response {
    let relay = relay_link.map(str::to_owned);
    if !connected(state) {
        return match start(state, link, relay_link, bypass, routing, false) {
            Ok(m) => {
                remember_profile(state, link, relay_link, bypass, routing);
                response(true, true, m)
            }
            Err(e) => response(false, connected(state), e),
        };
    }
    if state
        .last
        .as_ref()
        .is_some_and(|(l, r, _, rt)| l == link && *r == relay && *rt == routing.cloned())
    {
        return response(true, true, "VPN уже подключён к этому профилю.");
    }
    // Preferred path: replace the VPN outbound inside the running Xray; the TUN, routes and DNS stay up, and every
    // intermediate state of the swap blackholes traffic instead of letting it around the tunnel.
    match hot_switch(state, link, relay_link, bypass, routing) {
        HotSwitch::Switched => {
            remember_profile(state, link, relay_link, bypass, routing);
            return response(
                true,
                true,
                "VPN переключён на новый профиль без разрыва туннеля.",
            );
        }
        HotSwitch::Failed(error) => return response(false, connected(state), error),
        HotSwitch::NotApplicable(reason) => {
            eprintln!("горячая замена профиля недоступна ({reason}); перезапускаем Xray")
        }
    }
    // Fallback (different exclusions, Xray started by an older helper, API unavailable): restart Xray.
    let previous = state.last.clone();
    if let Err(e) = stop(state, true) {
        return response(false, connected(state), e);
    }
    match start(state, link, relay_link, bypass, routing, true) {
        Ok(m) => {
            remember_profile(state, link, relay_link, bypass, routing);
            response(true, true, m)
        }
        Err(e) => {
            // start() already rolled the network back (DNS restored); try to restore the old tunnel.
            if let Some((old_link, old_relay, old_bypass, old_routing)) = previous {
                match start(
                    state,
                    &old_link,
                    old_relay.as_deref(),
                    &old_bypass,
                    old_routing.as_ref(),
                    false,
                ) {
                    Ok(_) => {
                        remember_profile(
                            state,
                            &old_link,
                            old_relay.as_deref(),
                            &old_bypass,
                            old_routing.as_ref(),
                        );
                        return response(false, true, format!("{e}; возвращён прежний профиль"));
                    }
                    Err(e2) => {
                        state.last = None;
                        return response(
                            false,
                            connected(state),
                            format!("{e}; прежний профиль тоже не поднялся: {e2}"),
                        );
                    }
                }
            }
            state.last = None;
            response(false, connected(state), e)
        }
    }
}

enum HotSwitch {
    Switched,
    /** nothing was changed */
    NotApplicable(String),
    /** the tunnel may be blocked or restored */
    Failed(String),
}

/// `xray api <sub>` against the running instance's API socket.
fn xray_api(state: &HelperState, sub: &str, flags: &[&str], args: &[&str]) -> Result<(), String> {
    let output = Command::new(&state.xray)
        .args(xray_api_args(&api_server(&api_socket()), sub, flags, args))
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "xray api {sub}: {}",
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .last()
                .unwrap_or("ошибка")
                .trim()
        ))
    }
}
fn swap_file(name: &str, value: &serde_json::Value) -> Result<String, String> {
    let path = root_path(name);
    write_secure(&path, value.to_string().as_bytes())?;
    Ok(path.to_string_lossy().into_owned())
}
/// Parks a rule that blackholes everything behind the tail rule, then removes the tail rule: from here on all
/// non-excluded traffic is dropped until `unpark`.
fn park(state: &HelperState) -> Result<(), String> {
    let kill = swap_file(
        "swap-kill.json",
        &serde_json::json!({"routing": {"rules": [vpn_core::profile::kill_rule()]}}),
    )?;
    xray_api(state, "adrules", &["-append"], &[&kill])?;
    if let Err(e) = xray_api(state, "rmrules", &[], &["tail"]) {
        let _ = xray_api(state, "rmrules", &[], &["kill"]);
        return Err(e);
    }
    Ok(())
}
/// Restores the tail rule behind the kill rule (still blocking), then removes the kill rule.
fn unpark(state: &HelperState) -> Result<(), String> {
    let tail = swap_file(
        "swap-tail.json",
        &serde_json::json!({"routing": {"rules": [vpn_core::profile::tail_rule()]}}),
    )?;
    xray_api(state, "adrules", &["-append"], &[&tail])?;
    xray_api(state, "rmrules", &[], &["kill"])
}
fn replace_vpn_outbounds(state: &HelperState, outbounds: &serde_json::Value) -> Result<(), String> {
    let file = swap_file("swap-out.json", outbounds)?;
    let _ = xray_api(state, "rmo", &[], &["vpn-relay"]); // absent unless a relay is configured
    xray_api(state, "rmo", &[], &["vpn-out"])?;
    xray_api(state, "ado", &[], &[&file])
}
/// The VPN-related outbounds (relay first) of the TUN config for a profile.
fn vpn_outbounds(
    tun: &str,
    link: &str,
    relay: Option<&str>,
    bypass: &vpn_core::profile::Bypass,
) -> Result<serde_json::Value, String> {
    let config = vpn_core::profile::vless_tun_config_with_options(
        link,
        tun,
        relay,
        verbose_log(),
        Some(&api_listen()),
        bypass,
    )?;
    let mut list: Vec<serde_json::Value> = config["outbounds"]
        .as_array()
        .map(|o| {
            o.iter()
                .filter(|o| o["tag"] == "vpn-out" || o["tag"] == "vpn-relay")
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    list.sort_by_key(|o| o["tag"] != "vpn-relay");
    if !list.iter().any(|o| o["tag"] == "vpn-out") {
        return Err("В конфигурации нет outbound-а vpn-out".into());
    }
    Ok(serde_json::json!({"outbounds": list}))
}
fn hot_switch(
    state: &HelperState,
    link: &str,
    relay_link: Option<&str>,
    bypass: &vpn_core::profile::Bypass,
    routing: Option<&vpn_core::profile::RoutingBlock>,
) -> HotSwitch {
    let Some((old_link, old_relay, old_bypass, old_routing)) = state.last.clone() else {
        return HotSwitch::NotApplicable("профиль не отслеживается".into());
    };
    // Exclusion rules live in the config Xray was started with; if they changed, only a restart can apply them.
    if old_bypass != *bypass {
        return HotSwitch::NotApplicable("исключения изменились".into());
    }
    if old_routing.as_ref() != routing {
        return HotSwitch::NotApplicable("маршрутизация изменилась".into());
    }
    // An Xray started by a previous helper version listens on a TCP port and has no socket: only a restart moves it over.
    if !api_socket_present() {
        return HotSwitch::NotApplicable("у запущенного Xray нет сокета API".into());
    }
    let Ok(Some(record)) = read_record() else {
        return HotSwitch::NotApplicable("нет записи о процессе".into());
    };
    // AmneziaWG profiles are SOCKS outbounds to a local client: start the new one beside the old one first.
    let new_awg = if link.starts_with(vpn_core::awglink::SCHEME) {
        match spawn_awg(link) {
            Ok(a) => Some(a),
            Err(e) => return HotSwitch::NotApplicable(e),
        }
    } else {
        None
    };
    let new_eff = new_awg
        .as_ref()
        .map(AwgProc::link)
        .unwrap_or_else(|| link.to_owned());
    let old_eff = if old_link.starts_with(vpn_core::awglink::SCHEME) {
        match active_awg_link() {
            Some(l) => l,
            None => return HotSwitch::NotApplicable("клиент AmneziaWG не найден".into()),
        }
    } else {
        old_link.clone()
    };
    let (Ok(new), Ok(old)) = (
        vpn_outbounds(
            &record.tun_name,
            &new_eff,
            if new_awg.is_some() { None } else { relay_link },
            bypass,
        ),
        vpn_outbounds(
            &record.tun_name,
            &old_eff,
            if old_link.starts_with(vpn_core::awglink::SCHEME) {
                None
            } else {
                old_relay.as_deref()
            },
            &old_bypass,
        ),
    ) else {
        if let Some(mut a) = new_awg {
            let _ = terminate_child(&mut a.child);
        }
        return HotSwitch::NotApplicable("не удалось собрать outbound".into());
    };
    if let Err(e) = park(state) {
        if let Some(mut a) = new_awg {
            let _ = terminate_child(&mut a.child);
        }
        return HotSwitch::NotApplicable(e);
    }
    // From here on traffic is blocked; every exit path either restores the tunnel or leaves it blocked (never open).
    // `parked` tracks whether the kill rule is still in force so the rollback never parks twice (a second park could
    // remove the kill rule while the tail rule is already gone, which would open the tunnel).
    let mut parked = true;
    let swapped = replace_vpn_outbounds(state, &new)
        .and_then(|_| unpark(state))
        .and_then(|_| {
            parked = false;
            if tcp_probe(Duration::from_secs(6)) {
                Ok(())
            } else {
                Err("новый профиль не пропускает трафик".to_owned())
            }
        });
    if swapped.is_ok() {
        // Committed: the old client (if any) goes away; a non-AmneziaWG profile leaves none running.
        match new_awg {
            Some(a) => commit_awg(a),
            None => kill_awg(),
        }
        return HotSwitch::Switched;
    }
    let Err(error) = swapped else {
        return HotSwitch::Switched;
    };
    if let Some(mut a) = new_awg {
        let _ = terminate_child(&mut a.child);
    }
    // Roll back to the previous profile.
    if !parked {
        if let Err(e) = park(state) {
            return HotSwitch::Failed(format!("Не удалось переключить профиль: {error}; откат не удался ({e}); текущий профиль не работает, переподключите VPN"));
        }
    }
    let restored = replace_vpn_outbounds(state, &old).and_then(|_| unpark(state));
    match restored {
        Ok(()) if tcp_probe(Duration::from_secs(6)) => HotSwitch::Failed(format!("Не удалось переключить профиль: {error}; возвращён прежний профиль")),
        Ok(()) => HotSwitch::Failed(format!("Не удалось переключить профиль: {error}; прежний профиль тоже не пропускает трафик")),
        Err(e) => HotSwitch::Failed(format!("Не удалось переключить профиль: {error}; не удалось вернуть прежний ({e}). Трафик заблокирован: отключите и подключите VPN заново")),
    }
}
fn connected(state: &HelperState) -> bool {
    tunnel_running(state)
}
fn handle(state: &mut HelperState, req: Request) -> Response {
    match req.action.as_str() {
        "status" => {
            let is_connected = connected(state);
            response(
                true,
                is_connected,
                if is_connected {
                    "TUN подключён"
                } else {
                    "TUN отключён"
                },
            )
        }
        "start" => match req.link.as_deref() {
            Some(link) => {
                let was = connected(state);
                let bypass = req.bypass.clone().unwrap_or_default();
                match start(
                    state,
                    link,
                    req.relay_link.as_deref(),
                    &bypass,
                    req.routing.as_ref(),
                    false,
                ) {
                    Ok(m) => {
                        if !was {
                            remember_profile(
                                state,
                                link,
                                req.relay_link.as_deref(),
                                &bypass,
                                req.routing.as_ref(),
                            );
                        }
                        response(true, true, m)
                    }
                    Err(e) => response(false, connected(state), e),
                }
            }
            None => response(false, connected(state), "Не передан профиль клиента"),
        },
        "switch" => match req.link.as_deref() {
            Some(link) => switch(
                state,
                link,
                req.relay_link.as_deref(),
                &req.bypass.clone().unwrap_or_default(),
                req.routing.as_ref(),
            ),
            None => response(false, connected(state), "Не передан профиль клиента"),
        },
        "stop" => match stop(state, false) {
            Ok(()) => response(true, false, "VPN отключён; DNS восстановлен"),
            Err(e) => response(false, connected(state), e),
        },
        "get_autoconnect" => response(
            true,
            connected(state),
            if autoconnect_enabled() { "on" } else { "off" },
        ),
        "set_autoconnect" => match req.enabled {
            Some(enabled) => {
                match write_secure(&autoconnect_path(), if enabled { b"1" } else { b"0" }) {
                    Ok(()) => response(
                        true,
                        connected(state),
                        if enabled {
                            "Автоподключение при старте включено"
                        } else {
                            "Автоподключение при старте выключено"
                        },
                    ),
                    Err(e) => response(false, connected(state), e),
                }
            }
            None => response(false, connected(state), "Не передан флаг enabled"),
        },
        "log" => {
            let lines = req.lines.unwrap_or(50).clamp(1, 300);
            let filter = req
                .filter
                .as_deref()
                .filter(|f| !f.is_empty() && f.len() <= 64);
            match fs::read_to_string(xray_log()) {
                Ok(text) => {
                    let out = tail_log(&text, lines, filter);
                    response(
                        true,
                        connected(state),
                        if out.is_empty() {
                            "Нет строк журнала".to_owned()
                        } else {
                            out
                        },
                    )
                }
                Err(_) => response(true, connected(state), "Журнал Xray пуст или ещё не создан"),
            }
        }
        "stats" => {
            if !connected(state) {
                return response(false, false, "VPN не подключён");
            }
            if !api_socket_present() {
                return response(
                    false,
                    true,
                    "Статистика недоступна: у запущенного Xray нет сокета API, переподключите VPN",
                );
            }
            match Command::new(&state.xray)
                .args(xray_stats_args(&api_server(&api_socket())))
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
            {
                Ok(out) if out.status.success() => {
                    match parse_stats(&String::from_utf8_lossy(&out.stdout)) {
                        Ok(v) => response(true, true, v.to_string()),
                        Err(e) => response(false, true, e),
                    }
                }
                _ => response(false, true, "Статистика Xray недоступна"),
            }
        }
        "get_log_level" => response(
            true,
            connected(state),
            if verbose_log() { "info" } else { "warning" },
        ),
        "set_log_level" => match req.level.as_deref() {
            Some(level @ ("info" | "warning")) => {
                match write_secure(&root_path("log-level"), level.as_bytes()) {
                    Ok(()) => response(
                        true,
                        connected(state),
                        format!("Уровень журнала: {level}; применится при следующем подключении"),
                    ),
                    Err(e) => response(false, connected(state), e),
                }
            }
            _ => response(false, connected(state), "Допустимые уровни: info, warning"),
        },
        _ => response(false, connected(state), "Неизвестная команда помощника"),
    }
}
fn primary_gid(uid: u32) -> u32 {
    unsafe {
        let mut pwd: libc::passwd = std::mem::zeroed();
        let mut buf = vec![0u8; 8192];
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        if libc::getpwuid_r(
            uid,
            &mut pwd,
            buf.as_mut_ptr() as *mut libc::c_char,
            buf.len() as libc::size_t,
            &mut result,
        ) == 0
            && !result.is_null()
        {
            return pwd.pw_gid;
        }
    }
    #[cfg(target_os = "macos")]
    {
        20
    }
    #[cfg(target_os = "linux")]
    {
        uid
    }
}

#[cfg(target_os = "macos")]
fn peer_uid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } == 0 {
        Some(uid)
    } else {
        None
    }
}
#[cfg(target_os = "linux")]
fn peer_uid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let ok = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut _ as *mut libc::c_void,
            &mut len,
        )
    } == 0;
    if ok {
        Some(cred.uid)
    } else {
        None
    }
}

fn serve(uid: u32, xray: PathBuf) -> Result<(), String> {
    if unsafe { libc::geteuid() } != 0 {
        return Err("Помощник должен работать от root".into());
    }
    fs::create_dir_all(HELPER_DIR).map_err(|e| e.to_string())?;
    fs::set_permissions(HELPER_DIR, fs::Permissions::from_mode(0o700))
        .map_err(|e| e.to_string())?;
    let socket_path = Path::new(SOCKET);
    if let Ok(meta) = fs::symlink_metadata(socket_path) {
        if !meta.file_type().is_socket() {
            return Err("Путь сокета занят не сокетом".into());
        }
        fs::remove_file(socket_path).map_err(|e| e.to_string())?;
    }
    let listener = UnixListener::bind(socket_path).map_err(|e| e.to_string())?;
    fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    let cpath = std::ffi::CString::new(SOCKET).map_err(|e| e.to_string())?;
    if unsafe { libc::chown(cpath.as_ptr(), uid, primary_gid(uid)) } != 0 {
        return Err("Не удалось назначить владельца сокета".into());
    }
    // Left by a previous helper version, whose Xray API listened on a loopback TCP port.
    let _ = fs::remove_file(root_path("api-port"));
    let mut state = HelperState {
        uid,
        xray,
        active: None,
        last: None,
    };
    if let Some(record) = read_record()? {
        if record.start_time.is_empty() {
            if let Some((command, _)) = process_info(record.pid)? {
                if command.contains(&record.xray_path)
                    && command.contains(&record.config_path)
                    && command.contains("run -config")
                {
                    return Err("У запущенного Xray отсутствует сохранённое время старта. Отключите VPN прежней версией клиента перед обновлением helper-а.".into());
                }
            }
        }
        if process_matches(&record) {
            state.active = Some(Tunnel {
                child: None,
                record,
            });
        } else {
            let _ = fs::remove_file(root_path("process.json"));
            let _ = fs::remove_file(root_path("config.json"));
            remove_api_socket();
            if let Err(e) = restore_dns() {
                eprintln!("vpn-tun-helper: startup recovery: {e}");
            }
        }
    } else {
        remove_api_socket();
        if let Err(e) = restore_dns() {
            eprintln!("vpn-tun-helper: startup DNS recovery: {e}");
        }
    }
    if state.active.is_none() {
        kill_awg();
    }
    // A previous run saved its profile on disk: keep it in memory so profile switches
    // and fallbacks keep working even after this process restarts.
    if state.active.is_some() {
        if let Some(saved) = load_last_profile() {
            state.last = Some((saved.link, saved.relay_link, saved.bypass, saved.routing));
        }
    }
    let state = Arc::new(Mutex::new(state));
    let monitor_state = Arc::clone(&state);
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(1));
        if let Ok(mut state) = monitor_state.lock() {
            reap_exited_process(&mut state);
        }
    });
    // Boot-time autoconnect: the systemd unit / LaunchDaemon starts the helper on every boot,
    // so dialling the last profile here (with retries while the network comes up) connects
    // the VPN automatically after a reboot. The socket stays responsive while this retries.
    let boot_profile = state.lock().ok().and_then(|mut state| {
        if state.active.is_some() || !autoconnect_enabled() {
            return None;
        }
        let saved = load_last_profile()?;
        state.last = Some((
            saved.link.clone(),
            saved.relay_link.clone(),
            saved.bypass.clone(),
            saved.routing.clone(),
        ));
        Some(saved)
    });
    if let Some(profile) = boot_profile {
        let auto_state = Arc::clone(&state);
        thread::spawn(move || {
            for attempt in 1..=36 {
                if !autoconnect_enabled() {
                    eprintln!("vpn-tun-helper: autoconnect disabled, giving up");
                    return;
                }
                let done = auto_state
                    .lock()
                    .map(|mut state| {
                        if connected(&state) {
                            return true;
                        }
                        let bypass = profile.bypass.clone();
                        match start(
                            &mut state,
                            &profile.link,
                            profile.relay_link.as_deref(),
                            &bypass,
                            profile.routing.as_ref(),
                            false,
                        ) {
                            Ok(message) => {
                                remember_profile(
                                    &mut state,
                                    &profile.link,
                                    profile.relay_link.as_deref(),
                                    &bypass,
                                    profile.routing.as_ref(),
                                );
                                eprintln!("vpn-tun-helper: autoconnect succeeded: {message}");
                                true
                            }
                            Err(e) => {
                                eprintln!("vpn-tun-helper: autoconnect attempt {attempt}/36: {e}");
                                false
                            }
                        }
                    })
                    .unwrap_or(true);
                if done {
                    return;
                }
                thread::sleep(Duration::from_secs(10));
            }
            eprintln!("vpn-tun-helper: autoconnect gave up after 36 attempts");
        });
    }
    for incoming in listener.incoming() {
        let mut stream = match incoming {
            Ok(s) => s,
            Err(_) => continue,
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let authorized = peer_uid(&stream)
            .is_some_and(|uid| state.lock().map(|state| uid == state.uid).unwrap_or(false));
        let reply = if authorized {
            let mut line = String::new();
            match BufReader::new(&stream).take(64 * 1024).read_line(&mut line) {
                Ok(_) => match serde_json::from_str::<Request>(&line) {
                    Ok(r) => match state.lock() {
                        Ok(mut state) => handle(&mut state, r),
                        Err(_) => response(false, false, "Состояние helper недоступно"),
                    },
                    Err(_) => response(
                        false,
                        state.lock().map(|s| connected(&s)).unwrap_or(false),
                        "Некорректный запрос",
                    ),
                },
                Err(e) => response(
                    false,
                    state.lock().map(|s| connected(&s)).unwrap_or(false),
                    e.to_string(),
                ),
            }
        } else {
            response(
                false,
                state.lock().map(|s| connected(&s)).unwrap_or(false),
                "Клиент не авторизован",
            )
        };
        if let Ok(json) = serde_json::to_vec(&reply) {
            let _ = stream.write_all(&json);
            let _ = stream.write_all(b"\n");
        }
    }
    Ok(())
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 5 || args[1] != "serve" {
        eprintln!("usage: vpn-tun-helper serve UID XRAY --system");
        std::process::exit(2);
    }
    let uid = match parse_uid(&args[2]) {
        Ok(uid) => uid,
        Err(e) => {
            eprintln!("invalid UID: {e}");
            std::process::exit(2);
        }
    };
    let xray = PathBuf::from(&args[3]);
    // The final arg is a fixed marker to reject malformed LaunchDaemon argument lists.
    if args[4] != "--system" {
        eprintln!("invalid helper scope");
        std::process::exit(2);
    }
    if let Err(e) = serve(uid, xray) {
        eprintln!("vpn-tun-helper: {e}");
        std::process::exit(1);
    }
}

fn reap_exited_process(state: &mut HelperState) {
    // The embedded AmneziaWG client died while the tunnel is up: traffic is already blocked (no direct fallback), so
    // take the VPN down cleanly instead of leaving a silent blackhole.
    let awg_dead = AWG_ACTIVE.lock().ok().is_some_and(|mut g| {
        g.as_mut()
            .is_some_and(|a| a.child.try_wait().ok().flatten().is_some())
    });
    if awg_dead && connected(state) {
        eprintln!("vpn-tun-helper: клиент AmneziaWG завершился; VPN отключается");
        if let Err(e) = stop(state, false) {
            eprintln!("vpn-tun-helper: {e}");
        }
        state.last = None;
        return;
    }
    let record = state
        .active
        .as_ref()
        .map(|t| t.record.clone())
        .or_else(|| read_record().ok().flatten());
    let Some(record) = record else {
        return;
    };
    let child_exited = state
        .active
        .as_mut()
        .and_then(|t| t.child.as_mut())
        .and_then(|child| child.try_wait().ok().flatten())
        .is_some();
    if !child_exited && process_matches(&record) {
        return;
    }
    if let Some(mut tunnel) = state.active.take() {
        if let Some(child) = tunnel.child.as_mut() {
            let _ = child.try_wait();
        }
    }
    kill_awg();
    let _ = fs::remove_file(root_path("process.json"));
    let _ = fs::remove_file(root_path("config.json"));
    remove_api_socket();
    if let Err(e) = restore_dns() {
        eprintln!("vpn-tun-helper: failed to restore DNS after Xray exit: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_line_carries_the_port() {
        assert_eq!(parse_ready_line("READY 50123\n"), Some(50123));
        assert_eq!(parse_ready_line("READY 50123"), Some(50123));
        for bad in [
            "",
            "READY",
            "READY \n",
            "READY 0\n",
            "READY 70000\n",
            "READY 12 34\n",
            "ready 5000\n",
            " READY 5000\n",
            "READY -1\n",
            "2026/01/01 config: bad key\n",
        ] {
            assert_eq!(parse_ready_line(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn socks_link_carries_credentials_that_reach_the_xray_outbound() {
        let (user, pass) = random_socks_credentials().unwrap();
        let (user2, pass2) = random_socks_credentials().unwrap();
        for v in [&user, &pass, &user2, &pass2] {
            assert!(
                v.len() == 32 && v.bytes().all(|b| b.is_ascii_hexdigit()),
                "{v}"
            );
        }
        assert!(user != pass && user != user2 && pass != pass2);
        assert_eq!(
            socks_link("ab", "cd", 4242),
            "socks5://ab:cd@127.0.0.1:4242"
        );
        let config =
            vpn_core::profile::vless_config(&socks_link(&user, &pass, 4242), 10808).unwrap();
        assert_eq!(
            config["outbounds"][0]["settings"],
            serde_json::json!({"address":"127.0.0.1","port":4242,"user":user,"pass":pass})
        );
    }

    #[test]
    fn client_log_is_appended_and_emptied_only_when_too_large() {
        let path = std::env::temp_dir().join(format!("vpn-helper-awg-log-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        open_append_log(&path, 10)
            .unwrap()
            .write_all(b"first\n")
            .unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let mut still_open = open_append_log(&path, 10).unwrap();
        still_open.write_all(b"more\n").unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "first\nmore\n",
            "a log under the limit is kept"
        );
        open_append_log(&path, 10)
            .unwrap()
            .write_all(b"new\n")
            .unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "new\n",
            "a log over the limit is emptied"
        );
        still_open.write_all(b"old client\n").unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "new\nold client\n",
            "a writer that is still running appends after the reset"
        );
        let _ = fs::remove_file(&path);
    }

    fn sh(script: &str) -> Child {
        Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }
    fn ready_of(script: &str, timeout: Duration) -> Result<u16, String> {
        let mut child = sh(script);
        let stdout = child.stdout.take().unwrap();
        let result = wait_ready(&mut child, stdout, timeout);
        let _ = child.kill();
        let _ = child.wait();
        result
    }

    #[test]
    fn ready_port_is_read_from_the_client_stdout() {
        assert_eq!(
            ready_of("echo 'READY 4242'; exec sleep 5", Duration::from_secs(5)),
            Ok(4242)
        );
        assert!(ready_of("exit 3", Duration::from_secs(5))
            .unwrap_err()
            .contains("завершился"));
        assert!(ready_of("echo hello; exec sleep 5", Duration::from_secs(5))
            .unwrap_err()
            .contains("неожиданный"));
        let started = Instant::now();
        assert!(ready_of("exec sleep 5", Duration::from_millis(300))
            .unwrap_err()
            .contains("не запустился"));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn stats_sum_direct_and_vpn_outbounds_only() {
        let text = r#"{"stat":[{"name":"outbound>>>vpn-out>>>traffic>>>uplink","value":5},{"name":"outbound>>>vpn-out>>>traffic>>>downlink","value":70},{"name":"outbound>>>direct>>>traffic>>>downlink","value":900},{"name":"outbound>>>direct>>>traffic>>>uplink"},{"name":"outbound>>>vpn-relay>>>traffic>>>downlink","value":99},{"name":"user>>>x>>>traffic>>>uplink","value":1}]}"#;
        let v = parse_stats(text).unwrap();
        assert_eq!(v["direct"], serde_json::json!({"up":0,"down":900}));
        assert_eq!(v["vpn"], serde_json::json!({"up":5,"down":70}));
        assert!(parse_stats("nope").is_err());
    }

    #[test]
    fn log_tail_filters_limits_and_caps_size() {
        let text = "a direct bittorrent\nb vpn-out\nc direct bittorrent\nd direct bittorrent";
        assert_eq!(
            tail_log(text, 2, Some("bittorrent")),
            "c direct bittorrent\nd direct bittorrent"
        );
        assert_eq!(tail_log(text, 10, Some("nothing")), "");
        let big = "я".repeat(20_000);
        let out = tail_log(&big, 1, None);
        assert!(out.len() <= 8000 && out.chars().all(|c| c == 'я'));
    }

    #[test]
    fn connectivity_requires_at_least_one_successful_probe() {
        assert_eq!(probe_decision(None, None), None);
        assert_eq!(probe_decision(Some(false), None), None);
        assert_eq!(probe_decision(None, Some(false)), None);
        assert_eq!(probe_decision(Some(true), None), Some(true));
        assert_eq!(probe_decision(Some(false), Some(true)), Some(true));
        assert_eq!(probe_decision(Some(true), Some(false)), Some(true));
        assert_eq!(probe_decision(Some(false), Some(false)), Some(false));
    }

    #[test]
    fn uid_parser_rejects_invalid_and_root_values() {
        assert_eq!(parse_uid("501"), Ok(501));
        assert!(parse_uid("not-a-uid").is_err());
        assert!(parse_uid("0").is_err());
        assert!(parse_uid("-1").is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn parses_default_route_interface() {
        assert_eq!(
            default_route_interface("route to: default\ninterface: en7\n"),
            Ok("en7".into())
        );
        assert!(default_route_interface("route to: default\n").is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn parses_default_route_interface() {
        assert_eq!(
            default_route_interface(
                "1.1.1.1 via 192.168.1.1 dev enp4s0 src 192.168.1.138 uid 1000 \n    cache \n"
            ),
            Ok("enp4s0".into())
        );
        assert_eq!(
            default_route_interface("1.1.1.1 dev vpntun0 src 169.254.10.2 uid 0 \n    cache \n"),
            Ok("vpntun0".into())
        );
        assert!(default_route_interface("1.1.1.1 via 192.168.1.1 src 192.168.1.138\n").is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn parses_resolv_conf_nameservers() {
        let text = "# comment\nnameserver 1.1.1.1\nnameserver 127.0.0.53\noptions edns0\nsearch example.com\nnameserver not-an-ip\n";
        assert_eq!(
            parse_resolv_conf(text),
            vec!["1.1.1.1".to_string(), "127.0.0.53".to_string()]
        );
        assert!(parse_resolv_conf("# empty\n").is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn resolv_conf_backup_captures_link_or_file() {
        let backup = resolv_conf_backup().unwrap();
        assert!(
            backup.starts_with("symlink:") || backup.starts_with("file\n"),
            "{backup:?}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn maps_interface_to_network_service() {
        let services = "(1) Ethernet Adapter\n(Hardware Port: Ethernet, Device: en0)\n(2) USB LAN\n(Hardware Port: USB 10/100/1000 LAN, Device: en7)\n";
        assert_eq!(service_for_interface("en7", services), Ok("USB LAN".into()));
        assert!(service_for_interface("en9", services).is_err());
        assert!(service_for_interface(
            "en1",
            "(1) Ethernet\n(Hardware Port: Ethernet, Device: en10)\n"
        )
        .is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn detects_deleted_and_disabled_network_services() {
        let services =
            "An asterisk (*) denotes that a network service is disabled.\nWi-Fi\n*USB LAN\n";
        assert_eq!(parse_network_service_exists("USB LAN", services), Ok(true));
        assert_eq!(
            parse_network_service_exists("Ethernet", services),
            Ok(false)
        );
        assert!(parse_network_service_exists("Ethernet", "unexpected output").is_err());
    }
    #[cfg(target_os = "macos")]
    fn tunnel_order_fixture() -> &'static str {
        "An asterisk (*) denotes that a network service is disabled.\n(1) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n(2) Ethernet\n(Hardware Port: USB 10/100/1000 LAN, Device: en7)\n(9) Tailscale\n(Hardware Port: io.tailscale.ipn.macsys, Device: )\n(10) FoXray\n(Hardware Port: com.foxray.NEPacketTunnel, Device: )\n"
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn exact_match_wins_without_liveness_probe() {
        let order = tunnel_order_fixture();
        assert_eq!(
            resolve_active_service("en7", order, |_| panic!(
                "fallback must not probe on exact match"
            )),
            Ok("Ethernet".into())
        );
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn tunnel_default_falls_back_to_first_live_physical() {
        // utun0 держит default (Tailscale exit node), но службы для него нет — берём первый живой физический.
        assert_eq!(
            resolve_active_service("utun0", tunnel_order_fixture(), |d| d == "en0"),
            Ok("Wi-Fi".into())
        );
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn disabled_wifi_yields_next_live_physical() {
        let order = "An asterisk (*) denotes that a network service is disabled.\n(1) *Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n(2) Ethernet\n(Hardware Port: USB 10/100/1000 LAN, Device: en7)\n(9) Tailscale\n(Hardware Port: io.tailscale.ipn.macsys, Device: )\n";
        assert_eq!(
            resolve_active_service("utun0", order, |d| d == "en7"),
            Ok("Ethernet".into())
        );
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn tunnels_and_empty_devices_never_resolve() {
        let only_tunnels = "An asterisk (*) denotes that a network service is disabled.\n(9) Tailscale\n(Hardware Port: io.tailscale.ipn.macsys, Device: )\n(10) FoXray\n(Hardware Port: com.foxray.NEPacketTunnel, Device: )\n(11) Tunnel\n(Hardware Port: utun, Device: utun7)\n";
        // NE-сервисы с пустым Device никогда не выбираются, даже когда они первые и «все живы».
        assert_eq!(fallback_physical_service(only_tunnels, |_| true), None);
        // Маршрут ведёт в туннель без своей службы — понятная ошибка с именем интерфейса.
        let err = resolve_active_service("utun0", only_tunnels, |_| true).unwrap_err();
        assert!(
            err.contains("utun0") && err.contains("отключите VPN"),
            "{err}"
        );
        // Ни один физический интерфейс не active — та же понятная ошибка.
        let err = resolve_active_service("utun0", tunnel_order_fixture(), |_| false).unwrap_err();
        assert!(
            err.contains("активная физическая служба не найдена"),
            "{err}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn matching_tunnel_services_never_bypass_fallback() {
        for device in ["utun7", "ppp0", "gif0", "stf0", "ipsec0", "tap0", "tun0"] {
            let order = format!("(1) Tunnel\n(Hardware Port: VPN, Device: {device})\n(2) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n");
            assert!(is_tun_interface(device));
            assert_eq!(
                resolve_active_service(device, &order, |d| d == "en0"),
                Ok("Wi-Fi".into())
            );
            assert!(resolve_active_service(device, &order, |_| false).is_err());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn live_physical_services_yield_devices_for_awg_bind() {
        // AWG-пути нужен сам интерфейс (AWG_BIND_IFACE), а не имя службы.
        let devices: Vec<String> = live_physical_services(tunnel_order_fixture(), |d| d == "en0")
            .into_iter()
            .map(|s| s.device)
            .collect();
        assert_eq!(devices, vec!["en0".to_owned()]);
        let none: Vec<String> = live_physical_services(tunnel_order_fixture(), |_| false)
            .into_iter()
            .map(|s| s.device)
            .collect();
        assert!(none.is_empty());
    }

    #[test]
    fn dns_restore_keeps_conflicting_user_changes() {
        let journal = DnsJournal {
            service: "Ethernet".into(),
            original: vec!["192.0.2.1".into()],
            applied: vec!["1.1.1.1".into()],
            backup: None,
        };
        assert_eq!(
            dns_restore_action(&journal.applied, &journal),
            DnsRestoreAction::RestoreOriginal
        );
        assert_eq!(
            dns_restore_action(&journal.original, &journal),
            DnsRestoreAction::AlreadyRestored
        );
        assert_eq!(
            dns_restore_action(&["203.0.113.2".into()], &journal),
            DnsRestoreAction::Conflict
        );
    }
    #[test]
    fn conflict_snapshot_captures_tailscale_rewrite() {
        // Real case from 192.168.1.138: Tailscale overwrote resolv.conf mid-VPN with MagicDNS.
        let journal = DnsJournal {
            service: "resolv.conf".into(),
            original: vec!["192.168.1.1".into()],
            applied: vec!["1.1.1.1".into(), "1.0.0.1".into()],
            backup: Some("file\nnameserver 192.168.1.1\n".into()),
        };
        let current = vec!["100.100.100.100".to_owned()];
        assert_eq!(
            dns_restore_action(&current, &journal),
            DnsRestoreAction::Conflict
        );
        let text = conflict_snapshot_text(
            &journal,
            &current,
            "file\n# generated by tailscale\nnameserver 100.100.100.100\n",
        );
        assert!(text.contains("service=resolv.conf"), "{text}");
        assert!(text.contains(r#"current=["100.100.100.100"]"#), "{text}");
        assert!(text.contains("nameserver 100.100.100.100"), "{text}");
        assert!(text.contains("---"), "{text}");
    }

    #[test]
    fn dns_journal_survives_failed_restoration() {
        use std::cell::Cell;
        let journal = DnsJournal {
            service: "Ethernet".into(),
            original: vec![],
            applied: vec!["1.1.1.1".into()],
            backup: None,
        };
        let removed = Cell::new(false);
        let result = restore_dns_transaction(
            &journal,
            || Ok(journal.applied.clone()),
            |_| Err("set failed".into()),
            || {
                removed.set(true);
                Ok(())
            },
        );
        assert_eq!(result, Err("set failed".into()));
        assert!(!removed.get());
    }

    #[test]
    fn dns_journal_is_removed_only_after_verified_restoration() {
        use std::cell::{Cell, RefCell};
        let journal = DnsJournal {
            service: "Ethernet".into(),
            original: vec![],
            applied: vec!["1.1.1.1".into()],
            backup: None,
        };
        let current = RefCell::new(journal.applied.clone());
        let removed = Cell::new(false);
        let result = restore_dns_transaction(
            &journal,
            || Ok(current.borrow().clone()),
            |values| {
                *current.borrow_mut() = values.to_vec();
                Ok(())
            },
            || {
                removed.set(true);
                Ok(())
            },
        );
        assert!(result.is_ok());
        assert!(removed.get());
        assert_eq!(*current.borrow(), journal.original);
    }

    #[test]
    fn process_identity_includes_start_time() {
        let record = ProcessRecord {
            pid: 42,
            config_path: "/secure/config.json".into(),
            xray_path: "/secure/xray".into(),
            tun_name: "utun10".into(),
            start_time: "Tue Oct 27 12:00:00 2026".into(),
        };
        let command = "/secure/xray run -config /secure/config.json";
        assert!(matches_process_info(
            &record,
            command,
            "Tue Oct 27 12:00:00 2026"
        ));
        assert!(!matches_process_info(
            &record,
            command,
            "Tue Oct 27 12:00:01 2026"
        ));
        let mut old = record;
        old.start_time.clear();
        assert!(!matches_process_info(
            &old,
            command,
            "Tue Oct 27 12:00:00 2026"
        ));
    }

    #[test]
    fn hot_switch_outbounds_contain_only_the_vpn_side() {
        let link = "vless://12345678-1234-1234-1234-123456789abc@example.org:443?type=xhttp&security=tls&sni=example.org&path=%2F";
        let out =
            vpn_outbounds("utun9", link, None, &vpn_core::profile::Bypass::default()).unwrap();
        let tags: Vec<_> = out["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["tag"].as_str().unwrap().to_owned())
            .collect();
        // direct/block stay in the running config; only the replaceable outbound is swapped.
        assert_eq!(tags, vec!["vpn-out"]);
        assert!(vpn_outbounds(
            "utun9",
            "not a link",
            None,
            &vpn_core::profile::Bypass::default()
        )
        .is_err());
    }

    #[test]
    fn xray_api_is_addressed_through_the_unix_socket() {
        let server = api_server(&api_socket());
        assert_eq!(server, format!("unix:{}", api_socket().display()));
        // Flags first, then the server and the timeout, then positional arguments; the address stays one argument.
        assert_eq!(
            xray_api_args(&server, "adrules", &["-append"], &["/x/swap-kill.json"]),
            [
                "api",
                "adrules",
                "-append",
                "-s",
                server.as_str(),
                "-t",
                "5",
                "/x/swap-kill.json"
            ]
        );
        assert_eq!(
            xray_api_args(&server, "rmrules", &[], &["tail"]),
            ["api", "rmrules", "-s", server.as_str(), "-t", "5", "tail"]
        );
        assert_eq!(
            xray_api_args(&server, "rmo", &[], &["vpn-out"]),
            ["api", "rmo", "-s", server.as_str(), "-t", "5", "vpn-out"]
        );
        assert_eq!(
            xray_stats_args(&server),
            vec![
                "api".to_string(),
                "statsquery".to_string(),
                "-t".to_string(),
                "2".to_string(),
                format!("--server={server}")
            ]
        );
        // The config Xray is started with names the same socket, without the client-side prefix and with a private mode.
        let link = "vless://12345678-1234-1234-1234-123456789abc@example.org:443?type=xhttp&security=tls&sni=example.org&path=%2F";
        let config = vpn_core::profile::vless_tun_config_with_options(
            link,
            "utun9",
            None,
            false,
            Some(&api_listen()),
            &vpn_core::profile::Bypass::default(),
        )
        .unwrap();
        assert_eq!(
            config["api"]["listen"],
            serde_json::json!(format!("{},0600", api_socket().display()))
        );
    }

    #[test]
    fn autoconnect_flag_defaults_to_on() {
        for on in ["", "1", "on", "ON", " true ", "yes", "anything-else"] {
            assert!(parse_autoconnect(on), "{on:?}");
        }
        for off in [
            "0", "off", "OFF", "false", "False ", "no", "disable", "disabled",
        ] {
            assert!(!parse_autoconnect(off), "{off:?}");
        }
    }

    #[test]
    fn last_profile_round_trips_through_json() {
        let bypass = vpn_core::profile::Bypass {
            bittorrent: false,
            entries: vec!["example.com".into()],
        };
        let profile = LastProfile {
            link: "vless://uuid@host:443?security=reality".into(),
            relay_link: Some("vless://relay".into()),
            bypass,
            routing: None,
        };
        let bytes = serde_json::to_vec(&profile).unwrap();
        let back: LastProfile = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.link, profile.link);
        assert_eq!(back.relay_link, profile.relay_link);
        assert_eq!(back.bypass, profile.bypass);
        // Older files without bypass/relay still load with safe defaults.
        let legacy: LastProfile = serde_json::from_str(r#"{"link":"awg://abc"}"#).unwrap();
        assert_eq!(legacy.link, "awg://abc");
        assert_eq!(legacy.relay_link, None);
        assert_eq!(legacy.bypass, vpn_core::profile::Bypass::default());
        assert_eq!(legacy.routing, None);
    }
}
