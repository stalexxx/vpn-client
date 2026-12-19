use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};
pub mod compat;
#[cfg(unix)]
pub mod helper;
#[cfg(unix)]
pub mod vpn_control;

pub fn mcp_control_socket_path() -> Result<PathBuf, String> {
    Ok(compat::data_dir()?.join("mcp/control.sock"))
}

fn config_path() -> Result<PathBuf, String> {
    Ok(compat::data_dir()?.join("panel.json"))
}

fn valid_server_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn new_server_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    compat::random_bytes(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let (mut value, mut shift) = (0u64, 0);
    loop {
        let byte = *buf.get(*pos)?;
        *pos += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}
/// List codes (upper-case) in an Xray geoip.dat / geosite.dat: a protobuf of repeated entries whose field 1 is the code.
pub fn geo_codes(path: &std::path::Path) -> Result<std::collections::HashSet<String>, String> {
    let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let bad = || format!("Некорректная база: {}", path.display());
    let (mut pos, mut codes) = (0usize, std::collections::HashSet::new());
    while pos < data.len() {
        let tag = read_varint(&data, &mut pos).ok_or_else(bad)?;
        if tag & 7 != 2 {
            return Err(bad());
        }
        let len = read_varint(&data, &mut pos).ok_or_else(bad)? as usize;
        let end = pos
            .checked_add(len)
            .filter(|e| *e <= data.len())
            .ok_or_else(bad)?;
        if tag >> 3 == 1 {
            let entry = &data[pos..end];
            let mut p = 0;
            if read_varint(entry, &mut p) == Some(0x0a) {
                let n = read_varint(entry, &mut p).ok_or_else(bad)? as usize;
                if let Some(code) = entry.get(p..p + n) {
                    codes.insert(String::from_utf8_lossy(code).to_ascii_uppercase());
                }
            }
        }
        pos = end;
    }
    Ok(codes)
}
/// Reject `geoip:`/`geosite:` entries whose list is missing from the databases in `dir` (skipped when `dir` has none).
pub fn check_geo_entries(entries: &[String], dir: &std::path::Path) -> Result<(), String> {
    for (prefix, file) in [("geoip:", "geoip.dat"), ("geosite:", "geosite.dat")] {
        let wanted: Vec<&str> = entries
            .iter()
            .filter_map(|e| e.strip_prefix(prefix))
            .collect();
        if wanted.is_empty() || !dir.join(file).exists() {
            continue;
        }
        let codes = geo_codes(&dir.join(file))?;
        for name in wanted {
            let code = name.split('@').next().unwrap_or(name).to_ascii_uppercase();
            if !codes.contains(&code) {
                return Err(format!("В базе {file} нет списка «{prefix}{name}»"));
            }
        }
    }
    Ok(())
}
/// Names of the lists available in the shipped geoip.dat / geosite.dat (lower-case, sorted); empty when a database is absent.
pub fn geo_lists(dir: &std::path::Path) -> Result<serde_json::Value, String> {
    let names = |file: &str| -> Result<Vec<String>, String> {
        let path = dir.join(file);
        if !path.exists() {
            return Ok(Vec::new());
        }
        let mut list: Vec<String> = geo_codes(&path)?
            .into_iter()
            .map(|c| c.to_ascii_lowercase())
            .collect();
        list.sort();
        Ok(list)
    };
    Ok(serde_json::json!({"geoip": names("geoip.dat")?, "geosite": names("geosite.dat")?}))
}
static BYPASS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn bypass_path() -> Result<PathBuf, String> {
    Ok(config_path()?.with_file_name("bypass.json"))
}
/// Traffic that must not go through the tunnel (defaults: BitTorrent direct, no extra entries).
pub fn read_bypass() -> Result<profile::Bypass, String> {
    match fs::read(bypass_path()?) {
        Ok(data) => serde_json::from_slice::<profile::Bypass>(&data)
            .map_err(|_| "Некорректный файл исключений".to_owned())?
            .validated(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(profile::Bypass::default()),
        Err(e) => Err(e.to_string()),
    }
}
pub fn write_bypass(bypass: profile::Bypass) -> Result<profile::Bypass, String> {
    let bypass = bypass.validated()?;
    let _guard = BYPASS_LOCK
        .lock()
        .map_err(|_| "Не удалось заблокировать настройки")?;
    let path = bypass_path()?;
    let dir = path.parent().ok_or("Некорректный путь настроек")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    compat::restrict_file(file.as_file()).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut file, &bypass).map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    file.persist(&path).map_err(|e| e.to_string())?;
    Ok(bypass)
}
// Connections imported from a share link, not tied to any saved server.
#[derive(Clone, Serialize, Deserialize)]
struct ImportedProfile {
    id: String,
    name: String,
    share_link: String,
    added_at: u64,
    /// Legacy source metadata, retained when reading existing profiles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    awg_source: Option<String>,
}
static IMPORT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn imported_path() -> Result<PathBuf, String> {
    Ok(config_path()?.with_file_name("imported-profiles.json"))
}
fn read_imported(path: &std::path::Path) -> Result<Vec<ImportedProfile>, String> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data)
            .map_err(|_| "Список импортированных конфигураций повреждён".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}
fn write_imported(path: &std::path::Path, items: &[ImportedProfile]) -> Result<(), String> {
    let dir = path
        .parent()
        .ok_or("Некорректный путь к импортированным конфигурациям")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    compat::restrict_file(file.as_file()).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut file, items).map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
fn imported_summary(item: &ImportedProfile) -> serde_json::Value {
    let mut summary = link_details(&item.share_link);
    summary["id"] = item.id.clone().into();
    summary["name"] = item.name.clone().into();
    summary["awg_source"] = serde_json::json!(item.awg_source);
    summary
}
/// Host, port, transport, security and TLS verification shown for a share link. Never contains the link itself.
fn link_details(share_link: &str) -> serde_json::Value {
    let url = url::Url::parse(share_link).ok();
    let hysteria = url.as_ref().is_some_and(|u| u.scheme() == "hysteria2");
    let awg = url.as_ref().is_some_and(|u| u.scheme() == "awg");
    let query = |name: &str| {
        url.as_ref().and_then(|u| {
            u.query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        })
    };
    serde_json::json!({
        "host": url.as_ref().and_then(|u| u.host_str()).unwrap_or(""),
        "port": url.as_ref().and_then(|u| u.port()).unwrap_or(443),
        "transport": if awg { "awg".into() } else if hysteria { "hysteria2".into() } else { query("type").unwrap_or_else(|| "tcp".into()) },
        "security": query("security").unwrap_or_default(),
        "insecure": hysteria && url.as_ref().and_then(|u| u.query_pairs().filter(|(k, _)| k == "insecure").map(|(_, v)| matches!(v.as_ref(), "1" | "true")).last()).unwrap_or(false),
    })
}
fn valid_import_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
        return Err("Название должно быть от 1 до 128 символов".into());
    }
    Ok(name.to_owned())
}
/// `hy2://` is the same scheme as `hysteria2://`; stored links always use the latter.
fn normalise_share_link(link: String) -> String {
    match link.strip_prefix("hy2://") {
        Some(rest) => format!("hysteria2://{rest}"),
        None => link,
    }
}
/// The decoded `#fragment` of a share link: the name shown for it when none is given.
fn fragment_name(parsed: &url::Url) -> String {
    url::form_urlencoded::parse(
        parsed
            .fragment()
            .unwrap_or("")
            .replace('+', "%2B")
            .as_bytes(),
    )
    .map(|(k, v)| {
        if v.is_empty() {
            k.into_owned()
        } else {
            format!("{k}={v}")
        }
    })
    .collect()
}
fn extract_share_links(text: &str) -> Vec<String> {
    text.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',')
        .filter(|part| {
            part.starts_with("vless://")
                || part.starts_with("hysteria2://")
                || part.starts_with("hy2://")
        })
        .map(str::to_owned)
        .collect()
}
fn import_profiles_at(
    path: &std::path::Path,
    text: &str,
    name: Option<&str>,
) -> Result<Vec<serde_json::Value>, String> {
    // (link, suggested name): vless/hysteria2 links plus AmneziaWG (awg://, vpn://, a whole .conf).
    let mut candidates: Vec<Result<(String, Option<String>), String>> = extract_share_links(text)
        .into_iter()
        .map(|l| Ok((l, None)))
        .collect();
    candidates.extend(crate::awglink::extract_awg(text));
    if candidates.is_empty() {
        return Err(
            "В тексте нет ссылки vless://, hysteria2://, vpn:// или конфигурации AmneziaWG".into(),
        );
    }
    if name.is_some() && candidates.len() > 1 {
        return Err("Название можно задать только для одной ссылки".into());
    }
    let _guard = IMPORT_LOCK
        .lock()
        .map_err(|_| "Не удалось заблокировать список импортированных конфигураций")?;
    let mut items = read_imported(path)?;
    let mut added = Vec::new();
    let mut last_error = None;
    for candidate in candidates {
        let (link, suggested) = match candidate {
            Ok(v) => v,
            Err(e) => {
                last_error = Some(format!("Некорректная ссылка: {e}"));
                continue;
            }
        };
        let link = normalise_share_link(link);
        let is_awg = link.starts_with(crate::awglink::SCHEME);
        if !is_awg {
            if let Err(e) = crate::profile::vless_config(&link, 10808) {
                last_error = Some(format!("Некорректная ссылка: {e}"));
                continue;
            }
        }
        if items.iter().any(|item| item.share_link == link) {
            last_error = Some("Эта конфигурация уже импортирована".into());
            continue;
        }
        let parsed = url::Url::parse(&link).map_err(|_| "Некорректная ссылка")?;
        let fragment = fragment_name(&parsed);
        let fallback = suggested
            .as_deref()
            .map(valid_import_name)
            .and_then(Result::ok);
        let chosen = match name {
            Some(n) => valid_import_name(n)?,
            None => valid_import_name(&fragment)
                .ok()
                .or(fallback)
                .map(Ok)
                .unwrap_or_else(|| valid_import_name(parsed.host_str().unwrap_or("Импорт")))?,
        };
        let item = ImportedProfile {
            id: new_server_id()?,
            name: chosen,
            share_link: link,
            added_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            awg_source: None,
        };
        added.push(imported_summary(&item));
        items.push(item);
    }
    if added.is_empty() {
        return Err(last_error.unwrap_or_else(|| "Не удалось импортировать конфигурацию".into()));
    }
    write_imported(path, &items)?;
    Ok(added)
}
/// Imports a subscription's links in order under one locked write. A link that is already imported
/// keeps its existing profile (id and name untouched); new profiles take `name` when valid.
/// Returns the imported profile ids in input order.
pub(crate) fn import_subscription_links_at(
    path: &std::path::Path,
    items: &[(String, String)],
) -> Result<Vec<String>, String> {
    let _guard = IMPORT_LOCK
        .lock()
        .map_err(|_| "Не удалось заблокировать список импортированных конфигураций")?;
    let mut profiles = read_imported(path)?;
    let mut ids = Vec::with_capacity(items.len());
    let mut added = false;
    for (raw_link, name) in items {
        let link = normalise_share_link(raw_link.clone());
        if let Some(existing) = profiles.iter().find(|p| p.share_link == link) {
            ids.push(existing.id.clone());
            continue;
        }
        if crate::profile::vless_config(&link, 10808).is_err() {
            continue;
        }
        let chosen = valid_import_name(name)
            .ok()
            .or_else(|| {
                let host = url::Url::parse(&link).ok()?.host_str()?.to_owned();
                valid_import_name(&host).ok()
            })
            .unwrap_or_else(|| "Импорт".to_owned());
        let item = ImportedProfile {
            id: new_server_id()?,
            name: chosen,
            share_link: link,
            added_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            awg_source: None,
        };
        ids.push(item.id.clone());
        profiles.push(item);
        added = true;
    }
    if added {
        write_imported(path, &profiles)?;
    }
    Ok(ids)
}
/// Deletes every imported profile whose id is in `ids` under one locked write; unknown ids are ignored.
pub(crate) fn delete_imported_profiles_at(
    path: &std::path::Path,
    ids: &[String],
) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    let _guard = IMPORT_LOCK
        .lock()
        .map_err(|_| "Не удалось заблокировать список импортированных конфигураций")?;
    let mut profiles = read_imported(path)?;
    let before = profiles.len();
    profiles.retain(|p| !ids.iter().any(|id| id == &p.id));
    if profiles.len() != before {
        write_imported(path, &profiles)?;
    }
    Ok(())
}
pub fn import_profiles(text: &str, name: Option<&str>) -> Result<Vec<serde_json::Value>, String> {
    import_profiles_with(
        &imported_path()?,
        text,
        name,
        crate::subscription::fetch_subscription,
    )
}
fn import_profiles_with(
    path: &std::path::Path,
    text: &str,
    name: Option<&str>,
    fetch: impl FnOnce(&str) -> Result<String, String>,
) -> Result<Vec<serde_json::Value>, String> {
    let trimmed = text.trim();
    if trimmed.starts_with("http://") && !trimmed.contains(char::is_whitespace) {
        return Err("Поддерживаются только подписки по https://".into());
    }
    if let Some(url) = crate::subscription::subscription_url(text) {
        if name.is_some() {
            return Err("Название нельзя задать для подписки".into());
        }
        // Fetched before import_profiles_at takes IMPORT_LOCK, so the network call never holds the lock.
        let body = fetch(url)?;
        return import_profiles_at(path, &body, None);
    }
    import_profiles_at(path, text, name)
}
pub fn list_imported_profiles() -> Result<Vec<serde_json::Value>, String> {
    let _guard = IMPORT_LOCK
        .lock()
        .map_err(|_| "Не удалось заблокировать список импортированных конфигураций")?;
    Ok(read_imported(&imported_path()?)?
        .iter()
        .map(imported_summary)
        .collect())
}
fn update_imported(
    path: &std::path::Path,
    id: &str,
    change: impl FnOnce(&mut Vec<ImportedProfile>, usize) -> Result<(), String>,
) -> Result<(), String> {
    if !valid_server_id(id) {
        return Err("Некорректный идентификатор конфигурации".into());
    }
    let _guard = IMPORT_LOCK
        .lock()
        .map_err(|_| "Не удалось заблокировать список импортированных конфигураций")?;
    let mut items = read_imported(path)?;
    let index = items
        .iter()
        .position(|item| item.id == id)
        .ok_or("Конфигурация не найдена")?;
    change(&mut items, index)?;
    write_imported(path, &items)
}
pub fn rename_imported_profile(id: &str, name: &str) -> Result<(), String> {
    let name = valid_import_name(name)?;
    update_imported(&imported_path()?, id, |items, i| {
        items[i].name = name;
        Ok(())
    })
}
pub fn delete_imported_profile(id: &str) -> Result<(), String> {
    update_imported(&imported_path()?, id, |items, i| {
        items.remove(i);
        Ok(())
    })?;
    groups::remove_profile_group_member(&format!("imported:{id}"))
}
/// Find a VLESS/XHTTP relay among imported configurations.
pub fn imported_relay_link(exclude_id: &str) -> Result<Option<String>, String> {
    let _guard = IMPORT_LOCK
        .lock()
        .map_err(|_| "Не удалось заблокировать список импортированных конфигураций")?;
    Ok(read_imported(&imported_path()?)?
        .into_iter()
        .find(|item| {
            item.id != exclude_id
                && item.share_link.starts_with("vless://")
                && crate::profile::vless_xhttp_config(&item.share_link, 10808).is_ok()
        })
        .map(|item| item.share_link))
}

/// Optional explicit relay for REALITY profiles; the file contains a secret share link.
pub fn reality_relay_link() -> Result<Option<String>, String> {
    let path = config_path()?.with_file_name("reality-relay.json");
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let value: serde_json::Value =
        serde_json::from_slice(&data).map_err(|_| "Некорректная конфигурация Reality relay")?;
    let link = value
        .get("share_link")
        .and_then(|v| v.as_str())
        .ok_or("Не указан Reality relay")?;
    crate::profile::vless_xhttp_config(link, 10808)
        .map_err(|_| "Некорректный XHTTP relay для Reality")?;
    Ok(Some(link.to_owned()))
}
pub fn imported_share_link(id: &str) -> Result<String, String> {
    if !valid_server_id(id) {
        return Err("Некорректный идентификатор конфигурации".into());
    }
    let _guard = IMPORT_LOCK
        .lock()
        .map_err(|_| "Не удалось заблокировать список импортированных конфигураций")?;
    read_imported(&imported_path()?)?
        .into_iter()
        .find(|item| item.id == id)
        .map(|item| item.share_link)
        .ok_or_else(|| "Конфигурация не найдена".into())
}

/// Details of one imported configuration for the UI: a named, allowlisted subset of its fields.
/// The link never leaves this function. UUIDs, passwords, obfuscation passwords and AWG keys are not listed.
pub fn imported_profile_details(id: &str) -> Result<serde_json::Value, String> {
    if !valid_server_id(id) {
        return Err("Некорректный идентификатор конфигурации".into());
    }
    let _guard = IMPORT_LOCK
        .lock()
        .map_err(|_| "Не удалось заблокировать список импортированных конфигураций")?;
    let item = read_imported(&imported_path()?)?
        .into_iter()
        .find(|item| item.id == id)
        .ok_or("Конфигурация не найдена")?;
    Ok(profile_details(&item))
}

/// (label, value, warning)
type DetailRow = (&'static str, String, bool);

/// Query parameters of a vless/hysteria2 link that are safe to show, in display order.
const LINK_PARAMS: &[(&str, &str)] = &[
    ("Безопасность", "security"),
    ("Шифрование", "encryption"),
    ("SNI", "sni"),
    ("Отпечаток (fp)", "fp"),
    ("ALPN", "alpn"),
    ("Flow", "flow"),
    ("Путь", "path"),
    ("Host", "host"),
    ("Режим XHTTP", "mode"),
    ("gRPC serviceName", "serviceName"),
    ("Reality publicKey (pbk)", "pbk"),
    ("Reality shortId (sid)", "sid"),
    ("Reality spiderX (spx)", "spx"),
    ("Obfuscation", "obfs"),
];

/// AmneziaWG settings that are safe to show. PrivateKey and PresharedKey are never listed.
const AWG_KEYS: &[&str] = &[
    "Endpoint", "Address", "DNS", "MTU", "AllowedIPs", "Jc", "Jmin", "Jmax", "S1", "S2", "H1", "H2",
    "H3", "H4",
];

fn profile_details(item: &ImportedProfile) -> serde_json::Value {
    let (protocol, rows) = match url::Url::parse(&item.share_link) {
        Ok(url) if url.scheme() == "awg" => ("AmneziaWG", awg_rows(&item.share_link)),
        Ok(url) => (protocol_name(url.scheme()), link_rows(&url)),
        Err(_) => ("—", Vec::new()),
    };
    serde_json::json!({
        "id": item.id,
        "name": item.name,
        "added_at": item.added_at,
        "protocol": protocol,
        "fields": rows
            .into_iter()
            .map(|(label, value, warning)| serde_json::json!({"label": label, "value": value, "warning": warning}))
            .collect::<Vec<_>>(),
    })
}

fn protocol_name(scheme: &str) -> &'static str {
    match scheme {
        "vless" => "VLESS",
        "hysteria2" => "Hysteria 2",
        "socks5" => "SOCKS5",
        _ => "—",
    }
}

fn link_rows(url: &url::Url) -> Vec<DetailRow> {
    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    let mut rows: Vec<DetailRow> = vec![(
        "Сервер",
        format!("{}:{}", url.host_str().unwrap_or(""), url.port().unwrap_or(443)),
        false,
    )];
    if url.scheme() == "vless" {
        rows.push(("Транспорт", param("type").unwrap_or_else(|| "tcp".into()), false));
    }
    for &(label, name) in LINK_PARAMS {
        if let Some(value) = param(name) {
            rows.push((label, value, false));
        }
    }
    if url.scheme() == "hysteria2" || param("security").as_deref() == Some("tls") {
        // The last value wins, as in the import checks.
        let insecure = ["insecure", "allowInsecure"].iter().any(|name| {
            url.query_pairs()
                .filter(|(k, _)| k == name)
                .last()
                .is_some_and(|(_, v)| matches!(v.as_ref(), "1" | "true"))
        });
        rows.push(if insecure {
            ("Проверка TLS", "отключена: сертификат сервера не проверяется".into(), true)
        } else {
            ("Проверка TLS", "включена".into(), false)
        });
    }
    rows
}

fn awg_rows(link: &str) -> Vec<DetailRow> {
    let Ok(conf) = crate::awglink::link_to_conf(link) else {
        return Vec::new();
    };
    let mut values: std::collections::HashMap<&str, String> = Default::default();
    for line in conf.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if let Some(&name) = AWG_KEYS.iter().find(|&&name| name == key.trim()) {
            values.entry(name).or_insert_with(|| value.trim().to_owned());
        }
    }
    AWG_KEYS
        .iter()
        .filter_map(|&name| values.remove(name).map(|value| (name, value, false)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    const FAKE_TCP_TLS_LINK: &str = "vless://11111111-2222-3333-4444-555555555555@a.example.com:443?type=tcp&security=tls&flow=xtls-rprx-vision&fp=edge&sni=a.example.com&alpn=h2&encryption=none&allowInsecure=0&insecure=0&mode=stream-one&path=%2F#One";
    const FAKE_XHTTP_LINK: &str = "vless://11111111-2222-3333-4444-555555555555@a.example.com:8443?type=xhttp&security=tls&fp=safari&sni=a.example.com&alpn=h2&encryption=none&allowInsecure=0&insecure=0&mode=stream-one&path=%2Fx#Two";

    #[test]
    fn geo_database_lists_are_read_and_missing_ones_rejected() {
        // Two entries: [field1 { field1: "RU" }, field1 { field1: "PRIVATE" }].
        let entry = |code: &str| {
            let mut inner = vec![0x0a, code.len() as u8];
            inner.extend(code.bytes());
            let mut e = vec![0x0a, inner.len() as u8];
            e.extend(inner);
            e
        };
        let dir = tempfile::tempdir().unwrap();
        let mut data = entry("RU");
        data.extend(entry("PRIVATE"));
        fs::write(dir.path().join("geoip.dat"), &data).unwrap();
        let codes = geo_codes(&dir.path().join("geoip.dat")).unwrap();
        assert!(codes.contains("RU") && codes.contains("PRIVATE") && codes.len() == 2);
        assert!(check_geo_entries(&["geoip:ru".into(), "example.com".into()], dir.path()).is_ok());
        assert!(check_geo_entries(&["geoip:xx".into()], dir.path())
            .unwrap_err()
            .contains("geoip:xx"));
        // No geosite.dat in the directory: geosite entries are not checked (development builds).
        assert!(check_geo_entries(&["geosite:whatever".into()], dir.path()).is_ok());
        // The picker lists names lower-case and sorted; an absent database yields an empty list.
        let lists = geo_lists(dir.path()).unwrap();
        assert_eq!(lists["geoip"], serde_json::json!(["private", "ru"]));
        assert_eq!(lists["geosite"], serde_json::json!([]));
        fs::write(dir.path().join("geoip.dat"), [0x0a, 0x7f]).unwrap();
        assert!(geo_codes(&dir.path().join("geoip.dat")).is_err());
    }

    #[test]
    fn imports_amneziawg_conf_and_vpn_link() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("imported.json");
        let conf = "[Interface]\nPrivateKey = cGxlYXNlLWRvLW5vdC11c2UtdGhpcy1rZXktMDAwMDA=\nAddress = 10.8.1.2/32\nDNS = 1.1.1.1\n\n[Peer]\nPublicKey = cGxlYXNlLWRvLW5vdC11c2UtdGhpcy1rZXktMDAwMDA=\nAllowedIPs = 0.0.0.0/0\nEndpoint = 203.0.113.5:47821\n";
        let added = import_profiles_at(&path, conf, Some("silicon")).unwrap();
        assert_eq!(
            (
                added[0]["transport"].as_str(),
                added[0]["host"].as_str(),
                added[0]["port"].as_u64()
            ),
            (Some("awg"), Some("203.0.113.5"), Some(47821))
        );
        assert!(
            import_profiles_at(&path, conf, None).is_err(),
            "the same config is not imported twice"
        );
        assert!(import_profiles_at(&path, "[Interface]\n[Peer]\n", None).is_err());
        let stored = read_imported(&path).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(
            crate::awglink::link_to_conf(&stored[0].share_link).unwrap(),
            conf
        );
    }

    #[test]
    fn imported_summary_reports_hysteria_tls_verification() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("imported.json");
        for (query, expected) in [
            ("", false),
            ("?insecure=1", true),
            ("?insecure=true", true),
            ("?insecure=1&insecure=0", false),
            ("?insecure=0&insecure=1", true),
        ] {
            let link = format!("hy2://secret@example.com:443/{query}");
            let added = import_profiles_at(&path, &link, None).unwrap();
            assert_eq!(added[0]["insecure"], expected);
        }
    }

    #[test]
    fn profile_details_show_named_fields_and_never_secrets() {
        const UUID: &str = "11111111-2222-3333-4444-555555555555";
        const HY_PASSWORD: &str = "hy-secret-password";
        const OBFS_PASSWORD: &str = "obfs-secret-password";
        const AWG_CONF: &str = "[Interface]\nPrivateKey = cGxlYXNlLWRvLW5vdC11c2UtdGhpcy1rZXktMDAwMDA=\nAddress = 10.8.1.2/32\nDNS = 1.1.1.1\nMTU = 1280\nJc = 4\nJmin = 50\nJmax = 1000\nS1 = 94\nS2 = 125\nH1 = 1\nH2 = 2\nH3 = 3\nH4 = 4\n\n[Peer]\nPublicKey = cGxlYXNlLWRvLW5vdC11c2UtdGhpcy1rZXktMDAwMDA=\nPresharedKey = cGxlYXNlLWRvLW5vdC11c2UtdGhpcy1rZXktMDAwMDA=\nAllowedIPs = 0.0.0.0/0, ::/0\nEndpoint = 203.0.113.5:47821\nPersistentKeepalive = 25\n";
        let awg_link = crate::awglink::conf_to_link(AWG_CONF, Some("AWG")).unwrap();
        let cases: Vec<(String, Vec<&str>)> = vec![
            (
                format!("vless://{UUID}@a.example.com:443?type=tcp&security=tls&flow=xtls-rprx-vision&fp=edge&sni=a.example.com&alpn=h2&encryption=none&allowInsecure=0&insecure=0#One"),
                vec!["VLESS", "a.example.com:443", "xtls-rprx-vision", "включена"],
            ),
            (
                format!("vless://{UUID}@r.example.com:443?type=xhttp&security=reality&sni=r.example.com&fp=chrome&pbk=RealityPublicKeyExample&sid=ab12&mode=auto&path=%2Fx#R"),
                vec!["r.example.com:443", "RealityPublicKeyExample", "ab12", "Режим XHTTP"],
            ),
            (
                format!("hysteria2://{HY_PASSWORD}@hy.example.com:443/?sni=hy.example.com&obfs=salamander&obfs-password={OBFS_PASSWORD}&insecure=1#Hy"),
                vec!["Hysteria 2", "hy.example.com:443", "salamander", "отключена"],
            ),
            (
                awg_link,
                vec!["AmneziaWG", "203.0.113.5:47821", "10.8.1.2/32", "Jc", "MTU"],
            ),
        ];
        for (link, expected) in cases {
            let item = ImportedProfile {
                id: "0".repeat(32),
                name: "Test".into(),
                share_link: link,
                added_at: 1_700_000_000,
                awg_source: None,
            };
            let text = profile_details(&item).to_string();
            for secret in [UUID, HY_PASSWORD, OBFS_PASSWORD, "PrivateKey", "cGxlYXNl"] {
                assert!(!text.contains(secret), "{secret} leaked: {text}");
            }
            for needle in expected {
                assert!(text.contains(needle), "missing {needle}: {text}");
            }
        }
    }

    #[test]
    fn imports_links_from_text_and_manages_them() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("imported-profiles.json");
        let a = "vless://12345678-1234-1234-1234-123456789abc@example.org:443?type=xhttp&security=tls&sni=example.org&path=%2Fa#Home%20NL";
        let b = "vless://12345678-1234-1234-1234-123456789abd@example.net:443?type=xhttp&security=tls&sni=example.net&path=%2Fb";
        let added = import_profiles_at(&path, &format!("  {a}\n\n{b} \n"), None).unwrap();
        assert_eq!(added.len(), 2);
        assert_eq!(added[0]["name"], "Home NL");
        assert_eq!(added[1]["name"], "example.net");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(import_profiles_at(&path, a, None)
            .unwrap_err()
            .contains("уже"));
        assert!(import_profiles_at(&path, "hello", None).is_err());
        let hy = import_profiles_at(
            &path,
            "hy2://secret%3Aauth@example.com:443/?sni=example.com#HY",
            None,
        )
        .unwrap();
        assert_eq!(hy[0]["transport"], "hysteria2");
        assert!(read_imported(&path)
            .unwrap()
            .last()
            .unwrap()
            .share_link
            .starts_with("hysteria2://"));
        assert!(import_profiles_at(&path, "hysteria2://@example.com:443", None).is_err());
        update_imported(&path, hy[0]["id"].as_str().unwrap(), |items, i| {
            items.remove(i);
            Ok(())
        })
        .unwrap();
        assert!(import_profiles_at(&path, "vless://bad@example.org:443", None).is_err());
        assert!(import_profiles_at(&path, &format!("{a} {b}"), Some("x")).is_err());
        let id = added[0]["id"].as_str().unwrap().to_owned();
        update_imported(&path, &id, |items, i| {
            items[i].name = "Renamed".into();
            Ok(())
        })
        .unwrap();
        assert_eq!(read_imported(&path).unwrap()[0].name, "Renamed");
        update_imported(&path, &id, |items, i| {
            items.remove(i);
            Ok(())
        })
        .unwrap();
        assert_eq!(read_imported(&path).unwrap().len(), 1);
        assert!(update_imported(&path, "../x", |_, _| Ok(())).is_err());
    }

    #[test]
    fn relay_pickers_only_accept_xhttp_tls_links() {
        // TCP+TLS links parse for the main connection, but they must never be picked as a relay.
        assert!(crate::profile::vless_config(FAKE_TCP_TLS_LINK, 10808).is_ok());
        assert!(crate::profile::vless_xhttp_config(FAKE_TCP_TLS_LINK, 10808).is_err());
        assert!(crate::profile::vless_xhttp_config(FAKE_XHTTP_LINK, 10808).is_ok());
    }

    #[test]
    fn subscription_import_fetches_decodes_and_imports_links() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("imported-profiles.json");
        let body = STANDARD.encode(format!("{FAKE_XHTTP_LINK}\n{FAKE_TCP_TLS_LINK}\n"));
        let added = import_profiles_with(&path, "https://sub.example.com/fake", None, |url| {
            assert_eq!(url, "https://sub.example.com/fake");
            // The fake download gets the same decoding step as fetch_subscription.
            crate::subscription::decode_subscription(&body)
        })
        .unwrap();
        assert_eq!(added.len(), 2);
        let saved = read_imported(&path).unwrap();
        assert_eq!(saved.len(), 2);
        assert!(saved.iter().any(|i| i.share_link == FAKE_TCP_TLS_LINK));
    }

    #[test]
    fn subscription_import_rejects_a_name_before_fetching() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("imported-profiles.json");
        let err = import_profiles_with(&path, "https://sub.example.com/fake", Some("Mine"), |_| {
            panic!("the subscription must not be fetched")
        })
        .unwrap_err();
        assert!(err.contains("подписки"));
        assert!(!path.exists());
    }

    #[test]
    fn plain_http_subscription_url_is_refused_before_fetching() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("imported-profiles.json");
        let err = import_profiles_with(&path, "  http://sub.example.com/fake  ", None, |_| {
            panic!("an http URL must not be fetched")
        })
        .unwrap_err();
        assert!(err.contains("https://"));
        assert!(!path.exists());
    }
}

pub mod awglink;
pub mod browser_proxy;
pub mod groups;
pub mod probe;
pub mod profile;
#[cfg(unix)]
pub mod proxy;
pub mod subscription;
pub mod traffic;
#[cfg(unix)]
pub mod xray;
