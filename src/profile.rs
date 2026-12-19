use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use url::Url;

pub fn vless_config(link: &str, socks_port: u16) -> Result<Value, String> {
    let url = Url::parse(link).map_err(|_| "Invalid VLESS link")?;
    if url.scheme() == "hysteria2" {
        return hysteria2_config(link, socks_port);
    }
    if url.scheme() == "socks5" {
        return socks5_config(&url, socks_port);
    }
    if url
        .query_pairs()
        .any(|(k, v)| k == "security" && v == "reality")
    {
        return vless_reality_config(link, socks_port);
    }
    if url.query_pairs().any(|(k, v)| k == "type" && v == "tcp")
        && url
            .query_pairs()
            .any(|(k, v)| k == "security" && v == "tls")
    {
        return vless_tls_tcp_config(link, socks_port);
    }
    vless_xhttp_config(link, socks_port)
}

/// A loopback SOCKS5 proxy as the VPN outbound. The helper runs the embedded AmneziaWG client (`awgsocks`) on that
/// address and hands Xray this link instead of the `awg://` one. `socks5://user:pass@127.0.0.1:port` adds the
/// per-run credentials of that client (flat `user`/`pass` outbound settings, checked against Xray 26.10.21).
pub fn socks5_config(url: &Url, socks_port: u16) -> Result<Value, String> {
    let host = url.host_str().ok_or("Missing SOCKS address")?;
    let port = url.port().ok_or("Missing SOCKS port")?;
    if host != "127.0.0.1" || port == 0 || socks_port == 0 {
        return Err("Only a loopback SOCKS proxy is supported".into());
    }
    let decode = |v: &str| {
        percent_encoding::percent_decode_str(v)
            .decode_utf8()
            .map(|v| v.into_owned())
            .map_err(|_| "Invalid SOCKS credentials".to_owned())
    };
    let (user, pass) = (
        decode(url.username())?,
        decode(url.password().unwrap_or(""))?,
    );
    let mut settings = json!({"address":host,"port":port});
    if !user.is_empty() || !pass.is_empty() {
        // RFC 1929 needs both fields, 1..=255 bytes each.
        if user.is_empty() || pass.is_empty() || user.len() > 255 || pass.len() > 255 {
            return Err("Invalid SOCKS credentials".into());
        }
        settings["user"] = json!(user);
        settings["pass"] = json!(pass);
    }
    Ok(
        json!({"log":{"loglevel":"warning"},"inbounds":[{"listen":"127.0.0.1","port":socks_port,"protocol":"socks","settings":{"udp":true}}],"outbounds":[{"protocol":"socks","settings":settings}]}),
    )
}

/// Translate a Hysteria 2 share link into an Xray client configuration.
/// The link carries an authentication secret and must be kept private.
pub fn hysteria2_config(link: &str, socks_port: u16) -> Result<Value, String> {
    let url = Url::parse(link).map_err(|_| "Invalid Hysteria 2 link")?;
    if url.scheme() != "hysteria2" || url.password().is_some() || socks_port == 0 {
        return Err("Invalid Hysteria 2 configuration".into());
    }
    let auth = percent_encoding::percent_decode_str(url.username())
        .decode_utf8()
        .map_err(|_| "Invalid Hysteria 2 authentication")?
        .into_owned();
    if auth.is_empty() {
        return Err("Missing Hysteria 2 authentication".into());
    }
    let server = url.host_str().ok_or("Missing Hysteria 2 server")?;
    let port = url.port().ok_or("Missing Hysteria 2 port")?;
    let mut sni = None;
    let mut insecure = false;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "sni" => {
                if sni.replace(value.into_owned()).is_some() {
                    return Err("Duplicate Hysteria 2 SNI".into());
                }
            }
            "insecure" => {
                insecure = match value.as_ref() {
                    "0" | "false" => false,
                    "1" | "true" => true,
                    _ => return Err("Invalid Hysteria 2 TLS option".into()),
                }
            }
            "obfs" | "obfs-password" => {
                return Err("Hysteria 2 obfuscation is not supported".into())
            }
            _ => return Err("Unsupported Hysteria 2 parameter".into()),
        }
    }
    let sni = sni
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| server.to_owned());
    Ok(
        json!({"log":{"loglevel":"warning"},"inbounds":[{"listen":"127.0.0.1","port":socks_port,"protocol":"socks","settings":{"udp":true}}],"outbounds":[{"protocol":"hysteria","settings":{"version":2,"address":server,"port":port},"streamSettings":{"network":"hysteria","security":"tls","tlsSettings":{"serverName":sni,"alpn":["h3"],"allowInsecure":insecure},"hysteriaSettings":{"version":2,"auth":auth}}}]}),
    )
}

fn vless_reality_config(link: &str, socks_port: u16) -> Result<Value, String> {
    let url = Url::parse(link).map_err(|_| "Invalid VLESS link")?;
    let id = url.username();
    if url.scheme() != "vless"
        || url.password().is_some()
        || id.len() != 36
        || !id.chars().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
    {
        return Err("Invalid VLESS client UUID".into());
    }
    let mut fields = std::collections::HashMap::new();
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "type" | "security" | "sni" | "pbk" | "sid" | "fp" | "spx" | "flow" | "encryption"
            | "path" | "host" | "mode" | "extra" | "x_padding_bytes" | "serviceName"
            | "authority" => {}
            // A capability hint generated by subscription providers, not an Xray setting.
            "support-x25519mlkem768" if matches!(value.as_ref(), "true" | "false" | "0" | "1") => {
                continue
            }
            // Harmless defaults that share-link generators add: accepted only with their no-op values.
            "headerType" if matches!(value.as_ref(), "" | "none") => continue,
            "allowInsecure" | "insecure" if matches!(value.as_ref(), "" | "0" | "false") => {
                continue
            }
            "packetEncoding" if matches!(value.as_ref(), "" | "none" | "xudp") => continue,
            other => {
                return Err(format!(
                    "Unsupported REALITY parameter: {}",
                    other.chars().take(32).collect::<String>()
                ))
            }
        }
        if fields
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            return Err("Duplicate REALITY parameter".into());
        }
    }
    if !matches!(
        fields.get("type").map(String::as_str),
        Some("tcp" | "xhttp" | "grpc")
    ) || fields.get("security").map(String::as_str) != Some("reality")
        || fields.get("encryption").is_some_and(|v| v != "none")
        || socks_port == 0
    {
        return Err("Invalid VLESS TCP REALITY configuration".into());
    }
    let server = url.host_str().ok_or("Missing server")?;
    let port = url.port().ok_or("Missing server port")?;
    let sni = fields
        .get("sni")
        .filter(|s| !s.is_empty())
        .ok_or("Missing REALITY SNI")?;
    let pbk = fields
        .get("pbk")
        .filter(|s| {
            s.len() == 43
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        })
        .ok_or("Invalid REALITY public key")?;
    let sid = fields.get("sid").ok_or("Missing REALITY short ID")?;
    if sid.len() > 16 || sid.len() % 2 != 0 || !sid.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Invalid REALITY short ID".into());
    }
    let flow = fields.get("flow").map(String::as_str).unwrap_or("");
    if !["", "xtls-rprx-vision"].contains(&flow) {
        return Err("Unsupported VLESS flow".into());
    }
    let fingerprint = fields.get("fp").map(String::as_str).unwrap_or("chrome");
    if ![
        "chrome",
        "firefox",
        "safari",
        "ios",
        "android",
        "edge",
        "360",
        "qq",
        "random",
        "randomized",
    ]
    .contains(&fingerprint)
    {
        return Err("Unsupported REALITY fingerprint".into());
    }
    let spider = fields.get("spx").map(String::as_str).unwrap_or("/");
    if !spider.starts_with('/') || spider.chars().any(char::is_control) {
        return Err("Invalid REALITY spider path".into());
    }
    let network = fields.get("type").unwrap().as_str();
    let mut stream = json!({"network":network,"security":"reality","realitySettings":{"serverName":sni,"fingerprint":fingerprint,"publicKey":pbk,"shortId":sid,"spiderX":spider}});
    match network {
        "tcp" => {
            if [
                "path",
                "host",
                "mode",
                "extra",
                "x_padding_bytes",
                "serviceName",
                "authority",
            ]
            .iter()
            .any(|k| fields.contains_key(*k))
            {
                return Err("Unsupported TCP REALITY option".into());
            }
        }
        "grpc" => {
            if !flow.is_empty()
                || ["path", "host", "mode", "extra", "x_padding_bytes"]
                    .iter()
                    .any(|k| fields.contains_key(*k))
            {
                return Err("Unsupported gRPC REALITY option".into());
            }
            stream["grpcSettings"] = json!({"serviceName": fields.get("serviceName").map(String::as_str).unwrap_or(""), "authority": fields.get("authority").map(String::as_str).unwrap_or("")});
        }
        "xhttp" => {
            if !flow.is_empty()
                || fields.contains_key("serviceName")
                || fields.contains_key("authority")
            {
                return Err("Unsupported XHTTP REALITY option".into());
            }
            let path = fields.get("path").map(String::as_str).unwrap_or("/");
            if !path.starts_with('/') {
                return Err("Invalid XHTTP path".into());
            }
            let mode = fields.get("mode").map(String::as_str).unwrap_or("auto");
            if !["auto", "packet-up", "stream-up", "stream-one"].contains(&mode) {
                return Err("Invalid XHTTP mode".into());
            }
            let padding = fields
                .get("x_padding_bytes")
                .map(String::as_str)
                .unwrap_or("100-1000");
            if xmux_bounds(&json!(padding)).is_none() {
                return Err("Invalid XHTTP padding".into());
            }
            let mut extra = match fields.get("extra") {
                Some(value) => {
                    serde_json::from_str::<Value>(value).map_err(|_| "Invalid XHTTP extra")?
                }
                None => json!({}),
            };
            let extra = extra.as_object_mut().ok_or("Invalid XHTTP extra")?;
            if let Some(value) = extra.remove("mode") {
                if value != mode {
                    return Err("Conflicting XHTTP mode".into());
                }
            }
            if let Some(value) = extra.remove("xPaddingBytes") {
                if value != padding {
                    return Err("Conflicting XHTTP padding".into());
                }
            }
            let xmux = xhttp_xmux(Some(
                &serde_json::to_string(extra).map_err(|_| "Invalid XHTTP extra")?,
            ))?;
            stream["xhttpSettings"] = json!({"path":path,"host":fields.get("host").map(String::as_str).unwrap_or(""),"mode":mode,"xPaddingBytes":padding,"xmux":xmux});
        }
        _ => unreachable!(),
    }
    Ok(
        json!({"log":{"loglevel":"warning"},"inbounds":[{"listen":"127.0.0.1","port":socks_port,"protocol":"socks","settings":{"udp":true}}],"outbounds":[{"protocol":"vless","settings":{"vnext":[{"address":server,"port":port,"users":[{"id":id,"encryption":"none","flow":flow}]}]},"streamSettings":stream}]}),
    )
}

/// Translate a VLESS TLS XHTTP share URL into an Xray client configuration.
/// The returned configuration contains credentials and must be handled as secret.
const TLS_FINGERPRINTS: &[&str] = &[
    "chrome",
    "firefox",
    "safari",
    "ios",
    "android",
    "edge",
    "360",
    "qq",
    "random",
    "randomized",
];

/// xmux settings that `extra` may override (`maxReuseTimes` is written as `cMaxReuseTimes`).
const XMUX_KEYS: &[&str] = &[
    "maxConcurrency",
    "maxConnections",
    "cMaxReuseTimes",
    "maxReuseTimes",
    "hMaxRequestTimes",
    "hMaxReusableSecs",
    "hKeepAlivePeriod",
];

fn valid_client_uuid(id: &str) -> bool {
    id.len() == 36
        && id.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// Query parameters of a share link. Names outside `allowed` and repeated names are errors.
fn share_params(url: &Url, allowed: &[&str]) -> Result<HashMap<String, String>, String> {
    let mut params = HashMap::new();
    for (key, value) in url.query_pairs() {
        if !allowed.contains(&key.as_ref()) {
            let name: String = key.chars().take(32).collect();
            return Err(format!("Unsupported VLESS parameter: {name}"));
        }
        if params.insert(key.to_string(), value.into_owned()).is_some() {
            return Err(format!("Duplicate VLESS parameter: {key}"));
        }
    }
    Ok(params)
}

/// `allowInsecure` and `insecure` are accepted only with their no-op values, so certificate checks stay on.
fn check_insecure_flags(
    allow_insecure: Option<&str>,
    insecure: Option<&str>,
) -> Result<(), String> {
    if [allow_insecure, insecure]
        .into_iter()
        .flatten()
        .any(|v| !matches!(v, "" | "0" | "false"))
    {
        return Err("Insecure TLS is not supported".into());
    }
    Ok(())
}

/// The `fm` share parameter: only TCP fragmentation, stored as `streamSettings.finalmask`.
fn parse_finalmask(fm: &str) -> Result<Value, String> {
    const FRAGMENT_SETTINGS: &[&str] = &["packets", "length", "delay", "maxSplit"];
    let value: Value = serde_json::from_str(fm).map_err(|_| "Invalid finalmask JSON")?;
    let tcp = value
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.get("tcp"))
        .and_then(Value::as_array)
        .ok_or("Unsupported finalmask: only tcp is allowed")?;
    for item in tcp {
        let item = item
            .as_object()
            .filter(|item| item.len() == 2 && item.get("type") == Some(&json!("fragment")))
            .ok_or("Unsupported finalmask type: only fragment is allowed")?;
        let settings = item
            .get("settings")
            .and_then(Value::as_object)
            .ok_or("Invalid finalmask settings")?;
        let allowed = settings
            .iter()
            .all(|(k, v)| FRAGMENT_SETTINGS.contains(&k.as_str()) && v.is_string());
        if !allowed {
            return Err("Unsupported finalmask settings".into());
        }
    }
    Ok(value)
}

/// Bounds of an xmux value: a non-negative integer, or a string "N" / "N-M" with N <= M.
fn xmux_bounds(value: &Value) -> Option<(u64, u64)> {
    if let Some(n) = value.as_u64() {
        return Some((n, n));
    }
    let digits = |text: &str| -> Option<u64> {
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    };
    let text = value.as_str()?;
    match text.split_once('-') {
        None => digits(text).map(|n| (n, n)),
        Some((low, high)) => {
            let (low, high) = (digits(low)?, digits(high)?);
            (low <= high).then_some((low, high))
        }
    }
}

/// XHTTP xmux: the defaults, overridden key by key by the `extra` share parameter (only `xmux` is allowed there).
fn xhttp_xmux(extra: Option<&str>) -> Result<Value, String> {
    let mut xmux = json!({"maxConcurrency": "16-32", "maxConnections": 0, "cMaxReuseTimes": 0, "hMaxRequestTimes": "600-900", "hMaxReusableSecs": "1800-3000", "hKeepAlivePeriod": 0});
    let Some(extra) = extra else {
        return Ok(xmux);
    };
    let extra: Value = serde_json::from_str(extra).map_err(|_| "Invalid XHTTP extra")?;
    let extra = extra.as_object().ok_or("Invalid XHTTP extra")?;
    if extra.keys().any(|key| key != "xmux") {
        return Err("Unsupported XHTTP extra setting: only xmux is allowed".into());
    }
    let overrides = match extra.get("xmux") {
        None => return Ok(xmux),
        Some(value) => value.as_object().ok_or("Invalid XHTTP xmux")?,
    };
    let settings = xmux.as_object_mut().ok_or("Invalid XHTTP xmux")?;
    let mut seen = HashSet::new();
    for (key, value) in overrides {
        if !XMUX_KEYS.contains(&key.as_str()) {
            return Err(format!("Unsupported XHTTP xmux setting: {key}"));
        }
        if xmux_bounds(value).is_none() {
            return Err(format!("Invalid XHTTP xmux value: {key}"));
        }
        let name = if key == "maxReuseTimes" {
            "cMaxReuseTimes"
        } else {
            key.as_str()
        };
        if !seen.insert(name) {
            return Err("Duplicate XHTTP xmux setting".into());
        }
        settings.insert(name.to_owned(), value.clone());
    }
    // Xray rejects maxConcurrency together with a connection limit; a range may draw a positive limit.
    if let Some(connections) = overrides.get("maxConnections") {
        if xmux_bounds(connections).is_some_and(|(_, high)| high > 0) {
            if overrides.contains_key("maxConcurrency") {
                return Err(
                    "XHTTP xmux maxConcurrency and maxConnections cannot be combined".into(),
                );
            }
            settings.remove("maxConcurrency");
        }
    }
    Ok(xmux)
}

/// VLESS over plain TCP with TLS (no REALITY, no XHTTP), the form most panels export.
fn vless_tls_tcp_config(link: &str, socks_port: u16) -> Result<Value, String> {
    let url = Url::parse(link).map_err(|_| "Invalid VLESS link")?;
    if url.scheme() != "vless" || url.host_str().is_none() || url.password().is_some() {
        return Err("Expected a VLESS link with a host and client UUID".into());
    }
    let id = url.username();
    if !valid_client_uuid(id) {
        return Err("Invalid client UUID".into());
    }
    let params = share_params(
        &url,
        &[
            "type",
            "security",
            "flow",
            "fp",
            "sni",
            "alpn",
            "encryption",
            "allowInsecure",
            "insecure",
            "mode",
            "path",
            "headerType",
            "fm",
        ],
    )?;
    let get = |name: &str| params.get(name).map(String::as_str);
    if get("type") != Some("tcp") || get("security") != Some("tls") {
        return Err("Only VLESS with TLS and TCP is supported".into());
    }
    if get("encryption").is_some_and(|v| v != "none") {
        return Err("Unsupported VLESS encryption".into());
    }
    let flow = get("flow").unwrap_or("");
    if !["", "xtls-rprx-vision"].contains(&flow) {
        return Err("Unsupported VLESS flow".into());
    }
    // `mode` has no meaning over TCP and is ignored.
    if get("path").is_some_and(|p| !["", "/"].contains(&p)) {
        return Err("Unsupported TCP path".into());
    }
    if get("headerType").is_some_and(|h| !["", "none"].contains(&h)) {
        return Err("Unsupported TCP header type".into());
    }
    check_insecure_flags(get("allowInsecure"), get("insecure"))?;
    let server = url.host_str().ok_or("Missing server")?;
    let port = url.port().ok_or("Missing server port")?;
    let sni = get("sni").filter(|s| !s.is_empty()).unwrap_or(server);
    let alpn: Vec<String> = match get("alpn").filter(|s| !s.is_empty()) {
        Some(alpn) => alpn.split(',').map(str::to_owned).collect(),
        None => vec!["h2".into(), "http/1.1".into()],
    };
    let fingerprint = get("fp").unwrap_or("firefox");
    // A Go-default TLS fingerprint identifies a proxy; only browser (uTLS) profiles are accepted.
    if !TLS_FINGERPRINTS.contains(&fingerprint) {
        return Err("Unsupported TLS fingerprint".into());
    }
    if socks_port == 0 {
        return Err("Invalid local SOCKS port".into());
    }
    let mut config = json!({
        "log": {"loglevel": "warning"},
        "inbounds": [{"listen": "127.0.0.1", "port": socks_port, "protocol": "socks", "settings": {"udp": true}}],
        "outbounds": [{"protocol": "vless", "settings": {"vnext": [{"address": server, "port": port, "users": [{"id": id, "encryption": "none", "flow": flow}]}]}, "streamSettings": {"network": "tcp", "security": "tls", "tlsSettings": {"serverName": sni, "alpn": alpn, "fingerprint": fingerprint}}}]
    });
    if let Some(fm) = get("fm") {
        config["outbounds"][0]["streamSettings"]["finalmask"] = parse_finalmask(fm)?;
    }
    Ok(config)
}

pub fn vless_xhttp_config(link: &str, socks_port: u16) -> Result<Value, String> {
    let url = Url::parse(link).map_err(|_| "Invalid VLESS link")?;
    if url.scheme() != "vless" || url.host_str().is_none() || url.password().is_some() {
        return Err("Expected a VLESS link with a host and client UUID".into());
    }
    let id = url.username();
    if !valid_client_uuid(id) {
        return Err("Invalid client UUID".into());
    }
    let mut network = None;
    let mut security = None;
    let mut sni = None;
    let mut path = None;
    let mut host = None;
    let mut mode = None;
    let mut encryption = None;
    let mut alpn = None;
    let mut fingerprint = None;
    let mut allow_insecure = None;
    let mut insecure = None;
    let mut extra = None;
    let mut finalmask = None;
    for (key, value) in url.query_pairs() {
        let target = match key.as_ref() {
            "type" => &mut network,
            "security" => &mut security,
            "sni" => &mut sni,
            "path" => &mut path,
            "host" => &mut host,
            "mode" => &mut mode,
            "encryption" => &mut encryption,
            "alpn" => &mut alpn,
            "fp" => &mut fingerprint,
            "allowInsecure" => &mut allow_insecure,
            "insecure" => &mut insecure,
            "extra" => &mut extra,
            "fm" => &mut finalmask,
            _ => return Err(format!("Unsupported VLESS parameter: {key}")),
        };
        if target.replace(value.into_owned()).is_some() {
            return Err(format!("Duplicate VLESS parameter: {key}"));
        }
    }
    check_insecure_flags(allow_insecure.as_deref(), insecure.as_deref())?;
    if network.as_deref() != Some("xhttp") || security.as_deref() != Some("tls") {
        return Err("Only VLESS with TLS and XHTTP is supported".into());
    }
    if encryption.as_deref().unwrap_or("none") != "none" {
        return Err("Unsupported VLESS encryption".into());
    }
    let server = url.host_str().ok_or("Missing server")?;
    let port = url.port().ok_or("Missing server port")?;
    let sni = sni
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| server.to_owned());
    let path = path.unwrap_or_else(|| "/".to_owned());
    if !path.starts_with('/') {
        return Err("XHTTP path must begin with /".into());
    }
    let mut xhttp = json!({"path": path});
    if let Some(host) = host {
        xhttp["host"] = json!(host);
    }
    if let Some(mode) = mode {
        if !["auto", "packet-up", "stream-up", "stream-one"].contains(&mode.as_str()) {
            return Err("Unsupported XHTTP mode".into());
        }
        xhttp["mode"] = json!(mode);
    } else {
        // 3x-ui share links omit the mode; "auto" proved unreliable against this server, stream-one works.
        xhttp["mode"] = json!("stream-one");
    }
    // Explicit ranges instead of the core's defaults: fixed values (and defaults that change between Xray versions)
    // give the connection a recognisable pattern. Padding equals the server default, so any server accepts it;
    // xmux is client-only and spreads connection lifetime/reuse and caps parallel streams per connection.
    xhttp["xPaddingBytes"] = json!("100-1000");
    xhttp["xmux"] = xhttp_xmux(extra.as_deref())?;
    if let Some(fp) = fingerprint.as_deref() {
        // A Go-default TLS fingerprint identifies a proxy; only browser (uTLS) profiles are accepted.
        if !TLS_FINGERPRINTS.contains(&fp) {
            return Err("Unsupported TLS fingerprint".into());
        }
    }
    if socks_port == 0 {
        return Err("Invalid local SOCKS port".into());
    }
    let mut config = json!({
        "log": {"loglevel": "warning"},
        "inbounds": [{"listen": "127.0.0.1", "port": socks_port, "protocol": "socks", "settings": {"udp": true}}],
        "outbounds": [{"protocol": "vless", "settings": {"vnext": [{"address": server, "port": port, "users": [{"id": id, "encryption": "none"}]}]}, "streamSettings": {"network": "xhttp", "security": "tls", "tlsSettings": {"serverName": sni, "alpn": alpn.as_deref().map(|v| v.split(',').map(str::to_owned).collect::<Vec<_>>()).unwrap_or_else(|| vec!["h2".into()]), "fingerprint": fingerprint.unwrap_or_else(|| "firefox".into())}, "xhttpSettings": xhttp}}]
    });
    if let Some(fm) = finalmask.as_deref() {
        config["outbounds"][0]["streamSettings"]["finalmask"] = parse_finalmask(fm)?;
    }
    Ok(config)
}

// Public routes keep local networks and Tailscale reachable outside the tunnel.
const PUBLIC_TUN_ROUTES: &[&str] = &[
    "208.0.0.0/4",
    "200.0.0.0/5",
    "196.0.0.0/6",
    "194.0.0.0/7",
    "193.0.0.0/8",
    "192.0.0.0/9",
    "192.192.0.0/10",
    "192.128.0.0/11",
    "192.176.0.0/12",
    "192.160.0.0/13",
    "192.172.0.0/14",
    "192.170.0.0/15",
    "192.169.0.0/16",
    "128.0.0.0/3",
    "176.0.0.0/4",
    "160.0.0.0/5",
    "174.0.0.0/7",
    "173.0.0.0/8",
    "172.128.0.0/9",
    "172.64.0.0/10",
    "172.32.0.0/11",
    "172.0.0.0/12",
    "170.0.0.0/7",
    "168.0.0.0/8",
    "169.0.0.0/9",
    "169.128.0.0/10",
    "169.192.0.0/11",
    "169.224.0.0/12",
    "169.240.0.0/13",
    "169.248.0.0/14",
    "169.252.0.0/15",
    "169.255.0.0/16",
    "64.0.0.0/3",
    "112.0.0.0/5",
    "120.0.0.0/6",
    "124.0.0.0/7",
    "126.0.0.0/8",
    "104.0.0.0/5",
    "96.0.0.0/6",
    "102.0.0.0/7",
    "101.0.0.0/8",
    "100.128.0.0/9",
    "100.0.0.0/10",
    "32.0.0.0/3",
    "16.0.0.0/4",
    "12.0.0.0/6",
    "8.0.0.0/7",
    "11.0.0.0/8",
    "4.0.0.0/6",
    "2.0.0.0/7",
    "1.0.0.0/8",
    "8000::/2",
    "c000::/3",
    "e000::/4",
    "f000::/5",
    "f800::/6",
    "fe00::/9",
    "fec0::/10",
    "4000::/2",
    "2000::/3",
    "1000::/4",
    "800::/5",
    "400::/6",
    "200::/7",
    "100::/8",
    "80::/9",
    "40::/10",
    "20::/11",
    "10::/12",
    "8::/13",
    "4::/14",
    "2::/15",
    "1::/16",
    "0:8000::/17",
    "0:4000::/18",
    "0:2000::/19",
    "0:1000::/20",
    "0:800::/21",
    "0:400::/22",
    "0:200::/23",
    "0:100::/24",
    "0:80::/25",
    "0:40::/26",
    "0:20::/27",
    "0:10::/28",
    "0:8::/29",
    "0:4::/30",
    "0:2::/31",
    "0:1::/32",
    "0:0:8000::/33",
    "0:0:4000::/34",
    "0:0:2000::/35",
    "0:0:1000::/36",
    "0:0:800::/37",
    "0:0:400::/38",
    "0:0:200::/39",
    "0:0:100::/40",
    "0:0:80::/41",
    "0:0:40::/42",
    "0:0:20::/43",
    "0:0:10::/44",
    "0:0:8::/45",
    "0:0:4::/46",
    "0:0:2::/47",
    "0:0:1::/48",
    "0:0:0:8000::/49",
    "0:0:0:4000::/50",
    "0:0:0:2000::/51",
    "0:0:0:1000::/52",
    "0:0:0:800::/53",
    "0:0:0:400::/54",
    "0:0:0:200::/55",
    "0:0:0:100::/56",
    "0:0:0:80::/57",
    "0:0:0:40::/58",
    "0:0:0:20::/59",
    "0:0:0:10::/60",
    "0:0:0:8::/61",
    "0:0:0:4::/62",
    "0:0:0:2::/63",
    "0:0:0:1::/64",
    "::8000:0:0:0/65",
    "::4000:0:0:0/66",
    "::2000:0:0:0/67",
    "::1000:0:0:0/68",
    "::800:0:0:0/69",
    "::400:0:0:0/70",
    "::200:0:0:0/71",
    "::100:0:0:0/72",
    "::80:0:0:0/73",
    "::40:0:0:0/74",
    "::20:0:0:0/75",
    "::10:0:0:0/76",
    "::8:0:0:0/77",
    "::4:0:0:0/78",
    "::2:0:0:0/79",
    "::1:0:0:0/80",
    "::8000:0:0/81",
    "::4000:0:0/82",
    "::2000:0:0/83",
    "::1000:0:0/84",
    "::800:0:0/85",
    "::400:0:0/86",
    "::200:0:0/87",
    "::100:0:0/88",
    "::80:0:0/89",
    "::40:0:0/90",
    "::20:0:0/91",
    "::10:0:0/92",
    "::8:0:0/93",
    "::4:0:0/94",
    "::2:0:0/95",
    "::1:0:0/96",
    "::8000:0/97",
    "::4000:0/98",
    "::2000:0/99",
    "::1000:0/100",
    "::800:0/101",
    "::400:0/102",
    "::200:0/103",
    "::100:0/104",
    "::80:0/105",
    "::40:0/106",
    "::20:0/107",
    "::10:0/108",
    "::8:0/109",
    "::4:0/110",
    "::2:0/111",
    "::1:0/112",
    "::8000/113",
    "::4000/114",
    "::2000/115",
    "::1000/116",
    "::800/117",
    "::400/118",
    "::200/119",
    "::100/120",
    "::80/121",
    "::40/122",
    "::20/123",
    "::10/124",
    "::8/125",
    "::4/126",
    "::2/127",
    "::/128",
];

/// Convert a VLESS/TLS/XHTTP link into a full-system Xray TUN configuration.
pub fn vless_xhttp_tun_config(link: &str, interface: &str) -> Result<Value, String> {
    vless_tun_config_with_relay(link, interface, None)
}

/// Xray configuration for a browser proxy: the same outbounds, bypass and routing as the TUN tunnel, but the only
/// inbound is a SOCKS5 + HTTP listener on 127.0.0.1:`port`. Nothing touches the system routes or DNS.
pub fn vless_proxy_config(
    link: &str,
    relay_link: Option<&str>,
    port: u16,
    bypass: &Bypass,
    routing: Option<&RoutingBlock>,
) -> Result<Value, String> {
    if port == 0 {
        return Err("Некорректный порт прокси".into());
    }
    // The TUN interface name is only written into the inbound that is replaced below.
    let mut config = vless_tun_config_with_routing(link, "utun10", relay_link, false, None, bypass, routing)?;
    let sniffing = config["inbounds"][0]["sniffing"].clone();
    config["inbounds"] = json!([{
        "tag": "proxy-in",
        "listen": "127.0.0.1",
        "port": port,
        "protocol": "mixed",
        "settings": {"auth": "noauth", "udp": true},
        "sniffing": sniffing
    }]);
    config["log"] = json!({"loglevel": "warning"});
    Ok(config)
}

/// Xray configuration for a direct browser proxy: no VPN outbound at all. With `interface` set, every connection
/// leaves through that adapter (IP_BOUND_IF on macOS, IP_UNICAST_IF on Windows), so the proxy works while a tunnel is
/// up. Without it, connections follow the routing table, which is right while no tunnel is running.
pub fn direct_proxy_config(port: u16, interface: Option<&str>) -> Result<Value, String> {
    if port == 0 {
        return Err("Некорректный порт прокси".into());
    }
    let mut sockopt = json!({"domainStrategy": "UseIPv4"});
    if let Some(name) = interface {
        // The name goes into JSON, never into a shell. Windows adapter names contain spaces and Cyrillic.
        let lower = name.to_ascii_lowercase();
        let valid = !name.trim().is_empty()
            && name.len() <= 256
            && !name.chars().any(char::is_control)
            && !lower.starts_with("utun")
            && !lower.starts_with("vpntun")
            && lower != "vpnclient";
        if !valid {
            return Err("Не удалось определить физический сетевой интерфейс".into());
        }
        sockopt["interface"] = json!(name);
    }
    Ok(json!({
        "log": {"loglevel": "warning"},
        "inbounds": [{
            "tag": "proxy-in",
            "listen": "127.0.0.1",
            "port": port,
            "protocol": "mixed",
            "settings": {"auth": "noauth", "udp": true}
        }],
        "outbounds": [{
            "tag": "direct",
            "protocol": "freedom",
            "settings": {},
            "streamSettings": {"sockopt": sockopt}
        }]
    }))
}

/// What the tunnel must NOT carry: BitTorrent and user-listed domains / IPs / CIDRs go out directly.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bypass {
    #[serde(default = "default_true")]
    pub bittorrent: bool,
    #[serde(default)]
    pub entries: Vec<String>,
}
fn default_true() -> bool {
    true
}
impl Default for Bypass {
    fn default() -> Self {
        Bypass {
            bittorrent: true,
            entries: Vec::new(),
        }
    }
}

fn valid_domain(name: &str) -> bool {
    name.len() <= 253
        && name.contains('.')
        && name.split('.').all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}
/// A pattern with `*` standing for any characters, e.g. `video*.example.com` or `*.google.*`.
fn valid_wildcard(entry: &str) -> bool {
    entry.contains('*')
        && entry.chars().any(|c| c.is_ascii_alphanumeric())
        && !entry.contains("**")
        && entry.len() <= 253
        && valid_domain(&entry.replace('*', "x"))
}
fn is_wildcard(entry: &str) -> bool {
    entry.contains('*')
}
/// `geoip:ru` / `geosite:category-ru` — lists from Xray's geoip.dat / geosite.dat (name only; existence is checked against the files).
fn valid_geo(entry: &str) -> bool {
    let name = match entry
        .strip_prefix("geoip:")
        .or_else(|| entry.strip_prefix("geosite:"))
    {
        Some(n) => n,
        None => return false,
    };
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.@!".contains(c))
}
fn is_ip_entry(entry: &str) -> bool {
    valid_ip_or_cidr(entry) || entry.starts_with("geoip:")
}
fn valid_ip_or_cidr(entry: &str) -> bool {
    match entry.split_once('/') {
        None => entry.parse::<std::net::IpAddr>().is_ok(),
        Some((ip, bits)) => match (ip.parse::<std::net::IpAddr>(), bits.parse::<u8>()) {
            (Ok(std::net::IpAddr::V4(_)), Ok(n)) => n <= 32,
            (Ok(std::net::IpAddr::V6(_)), Ok(n)) => n <= 128,
            _ => false,
        },
    }
}
impl Bypass {
    /// Lowercase, de-duplicate and strictly validate every entry (a domain, an IP or a CIDR).
    pub fn validated(self) -> Result<Bypass, String> {
        let mut entries: Vec<String> = Vec::new();
        for raw in &self.entries {
            let entry = raw.trim().to_ascii_lowercase();
            // `*.example.com` is just the domain rule (it already covers subdomains); other `*` stay as patterns.
            let entry = match entry.strip_prefix("*.") {
                Some(rest) if !rest.contains('*') && rest.contains('.') => rest.to_owned(),
                _ => entry,
            };
            if entry.is_empty() {
                continue;
            }
            if !(valid_ip_or_cidr(&entry)
                || valid_geo(&entry)
                || valid_domain(&entry)
                || valid_wildcard(&entry))
            {
                return Err(format!(
                    "Не похоже на домен, IP или подсеть: {}",
                    raw.chars().take(40).collect::<String>()
                ));
            }
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
        if entries.len() > 200 {
            return Err("Слишком много исключений (максимум 200)".into());
        }
        Ok(Bypass {
            bittorrent: self.bittorrent,
            entries,
        })
    }
}

/// A subscription-provided routing/DNS block: domains and IP lists that go directly, plus the DNS server
/// used for those domains. When present it replaces the generated base routing (global bypass settings).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingBlock {
    /// DNS server address for `domains`, e.g. `https://77.88.8.8/dns-query`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
    /// Xray domain matchers routed directly and resolved through `address`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
    /// IPs/CIDRs/`geoip:` lists routed directly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ips: Vec<String>,
    /// Xray domain strategy (default: `IPIfNonMatch`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub domain_strategy: String,
}
impl RoutingBlock {
    pub fn is_empty(&self) -> bool {
        self.address.trim().is_empty()
            && self.domains.is_empty()
            && self.ips.is_empty()
            && self.domain_strategy.trim().is_empty()
    }
    /// Trim, de-duplicate and validate the block before storing or applying it.
    pub fn validated(self) -> Result<RoutingBlock, String> {
        let address = self.address.trim().to_owned();
        if !address.is_empty() {
            if address.len() > 512 || address.chars().any(char::is_control) {
                return Err("Некорректный адрес DNS-сервера".into());
            }
            if url::Url::parse(&address).is_err() || !address.contains("://") {
                return Err("Некорректный адрес DNS-сервера".into());
            }
        }
        let clean = |items: Vec<String>,
                     what: &str,
                     check: fn(&str) -> bool|
         -> Result<Vec<String>, String> {
            let mut out: Vec<String> = Vec::new();
            for raw in items {
                let item = raw.trim().to_owned();
                if item.is_empty() {
                    continue;
                }
                if !check(&item) {
                    return Err(format!(
                        "Некорректная запись в {what}: {}",
                        item.chars().take(60).collect::<String>()
                    ));
                }
                if !out.contains(&item) {
                    out.push(item);
                }
            }
            if out.len() > 1000 {
                return Err(format!("Слишком много записей в {what} (максимум 1000)"));
            }
            Ok(out)
        };
        let valid_domain_matcher = |e: &str| {
            e.len() <= 256
                && !e.chars().any(|c| c.is_whitespace() || c.is_control())
                && (valid_geo(e)
                    || e.starts_with("domain:")
                    || e.starts_with("full:")
                    || e.starts_with("keyword:")
                    || e.starts_with("regexp:")
                    || valid_domain(e)
                    || valid_wildcard(e))
        };
        let valid_ip_matcher = |e: &str| {
            e.len() <= 256
                && !e.chars().any(|c| c.is_whitespace() || c.is_control())
                && (valid_ip_or_cidr(e) || e.starts_with("geoip:"))
        };
        let domains = clean(self.domains, "доменах", valid_domain_matcher)?;
        let ips = clean(self.ips, "IP-адресах", valid_ip_matcher)?;
        let domain_strategy = self.domain_strategy.trim().to_owned();
        if !domain_strategy.is_empty()
            && !["AsIs", "IPIfNonMatch", "IPOnDemand"].contains(&domain_strategy.as_str())
        {
            return Err("Стратегия доменов: AsIs, IPIfNonMatch или IPOnDemand".into());
        }
        let block = RoutingBlock {
            address,
            domains,
            ips,
            domain_strategy,
        };
        if block.is_empty() {
            return Err("Блок маршрутизации пуст".into());
        }
        Ok(block)
    }
}

/// Build a full-system TUN config, optionally dialing a Hysteria 2 outbound
/// through an established VLESS/XHTTP relay for networks that block UDP.
pub fn vless_tun_config_with_relay(
    link: &str,
    interface: &str,
    relay_link: Option<&str>,
) -> Result<Value, String> {
    vless_tun_config_with_options(link, interface, relay_link, false, None, &Bypass::default())
}

/// The final routing rule of the TUN config: all remaining traffic goes to the VPN outbound.
pub fn tail_rule() -> Value {
    json!({"type": "field", "network": "tcp,udp", "outboundTag": "vpn-out", "ruleTag": "tail"})
}
/// Parked behind `tail` during a profile switch; becomes effective once `tail` is removed and drops everything.
pub fn kill_rule() -> Value {
    json!({"type": "field", "network": "tcp,udp", "outboundTag": "block", "ruleTag": "kill"})
}

/// Where Xray's gRPC API (stats, outbound and routing control) listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiListen {
    /// Loopback TCP port: reachable by every local process (kept for Windows).
    Tcp(u16),
    /// Absolute path of a unix socket, created by Xray with mode 0600 so that only its own user can connect.
    Unix(String),
}
/// Longest unix socket path macOS accepts (`sun_path` is 104 bytes including the terminating NUL).
pub const API_SOCKET_PATH_MAX: usize = 103;
const API_SOCKET_MODE_SUFFIX: &str = ",0600";
impl ApiListen {
    /// The value of `api.listen` in the Xray config.
    pub fn listen_value(&self) -> Result<String, String> {
        match self {
            ApiListen::Tcp(port) => Ok(format!("127.0.0.1:{port}")),
            ApiListen::Unix(path) => {
                // Xray takes the path as is (no `unix:` prefix, absolute only) and splits the mode off at the comma.
                if !path.starts_with('/') {
                    return Err("Путь сокета API должен быть абсолютным".into());
                }
                if path.contains(',') || path.chars().any(char::is_control) {
                    return Err("Путь сокета API содержит недопустимые символы".into());
                }
                if path.len() + API_SOCKET_MODE_SUFFIX.len() > API_SOCKET_PATH_MAX {
                    return Err("Путь сокета API слишком длинный".into());
                }
                Ok(format!("{path}{API_SOCKET_MODE_SUFFIX}"))
            }
        }
    }
}

/// Same as `vless_tun_config_with_relay`; `verbose` turns on the info level and the
/// access log (it records destination addresses, so it is opt-in and diagnostic only).
pub fn vless_tun_config_with_options(
    link: &str,
    interface: &str,
    relay_link: Option<&str>,
    verbose: bool,
    api: Option<&ApiListen>,
    bypass: &Bypass,
) -> Result<Value, String> {
    vless_tun_config_with_routing(link, interface, relay_link, verbose, api, bypass, None)
}

/// Like `vless_tun_config_with_options`, but a subscription routing block replaces the base bypass routing.
pub fn vless_tun_config_with_routing(
    link: &str,
    interface: &str,
    relay_link: Option<&str>,
    verbose: bool,
    api: Option<&ApiListen>,
    bypass: &Bypass,
    routing: Option<&RoutingBlock>,
) -> Result<Value, String> {
    let macos_name =
        interface.starts_with("utun") && interface[4..].chars().all(|c| c.is_ascii_digit());
    let linux_name = interface.starts_with("vpntun")
        && !interface[6..].is_empty()
        && interface[6..].chars().all(|c| c.is_ascii_digit());
    // Windows (wintun) adapters have a free-form name; accept a short alphanumeric one.
    let named = !interface.is_empty()
        && interface.len() <= 32
        && interface
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !macos_name && !linux_name && !(cfg!(windows) && named) {
        return Err("Invalid TUN interface name".into());
    }
    let mut config = vless_config(link, 10808)?;
    // Helper keeps Xray's stdout in a root-only xray.log; an empty access path sends the access log there.
    // Per-outbound traffic counters, readable through the API's StatsService.
    if let Some(api) = api {
        let listen = api.listen_value()?;
        config["stats"] = json!({});
        config["policy"] =
            json!({"system": {"statsOutboundUplink": true, "statsOutboundDownlink": true}});
        // HandlerService/RoutingService let the helper swap the VPN outbound in place (profile switch without restarting Xray).
        config["api"] = json!({"tag": "api", "listen": listen, "services": ["StatsService", "HandlerService", "RoutingService"]});
    }
    if verbose {
        config["log"] = json!({"loglevel": "info", "access": ""});
    }
    if let Some(relay_link) = relay_link {
        if !link.starts_with("hysteria2://")
            && config["outbounds"][0]["streamSettings"]["security"] != "reality"
        {
            return Err("A relay is supported only for Hysteria 2 or REALITY".into());
        }
        let mut relay = vless_config(relay_link, 10808)?["outbounds"][0].clone();
        if relay["protocol"] != "vless"
            || relay["streamSettings"]["network"] != "xhttp"
            || relay["streamSettings"]["security"] != "tls"
        {
            return Err("The Hysteria relay must be VLESS over TLS/XHTTP".into());
        }
        relay["tag"] = json!("vpn-relay");
        config["outbounds"][0]["streamSettings"]["sockopt"]["dialerProxy"] = json!("vpn-relay");
        config["outbounds"]
            .as_array_mut()
            .ok_or("Invalid outbound config")?
            .push(relay);
    }
    config["inbounds"] = json!([{
        "tag": "tun-in",
        "port": 0,
        "protocol": "tun",
        "settings": {
            "name": interface,
            "mtu": 1400,
            "gateway": ["169.254.10.1/30"],
            "autoSystemRoutingTable": PUBLIC_TUN_ROUTES,
            "autoOutboundsInterface": "auto"
        },
        "sniffing": {"enabled": true, "destOverride": ["http", "tls", "quic"], "routeOnly": true}
    }]);
    config["outbounds"][0]["tag"] = json!("vpn-out");
    // BitTorrent goes straight out of the physical interface, not through the VPN.
    config["outbounds"]
        .as_array_mut()
        .ok_or("Invalid outbound config")?
        .push(json!({"tag": "direct", "protocol": "freedom"}));
    let mut rules: Vec<Value> = Vec::new();
    if let Some(routing) = routing {
        let routing = routing.clone().validated()?;
        if !routing.domains.is_empty() {
            // Domains going direct must be dialed by name over IPv4, the same as the base bypass routing.
            config["inbounds"][0]["sniffing"]["routeOnly"] = json!(false);
            if let Some(direct) = config["outbounds"]
                .as_array_mut()
                .and_then(|o| o.iter_mut().find(|o| o["tag"] == "direct"))
            {
                direct["settings"] = json!({"domainStrategy": "UseIPv4"});
            }
            let mut servers: Vec<Value> = Vec::new();
            if !routing.address.is_empty() {
                servers.push(json!({"address": routing.address, "domains": routing.domains}));
            }
            servers.push(json!("tcp://1.1.1.1"));
            servers.push(json!("tcp://1.0.0.1"));
            config["dns"] = json!({"servers": servers, "queryStrategy": "UseIPv4"});
            // Direct DNS queries for the fallback/servers themselves.
            rules.push(json!({"type": "field", "ip": ["1.1.1.1", "1.0.0.1"], "port": "53", "network": "tcp", "outboundTag": "direct"}));
            if let Ok(url) = url::Url::parse(&routing.address) {
                if let Some(host) = url
                    .host_str()
                    .and_then(|h| h.parse::<std::net::IpAddr>().ok())
                {
                    rules.push(json!({"type": "field", "ip": [host.to_string()], "port": "443", "network": "tcp", "outboundTag": "direct"}));
                }
            }
            rules
                .push(json!({"type": "field", "domain": routing.domains, "outboundTag": "direct"}));
        } else if !routing.address.is_empty() {
            config["dns"] = json!({"servers": [routing.address], "queryStrategy": "UseIPv4"});
        }
        if !routing.ips.is_empty() {
            rules.push(json!({"type": "field", "ip": routing.ips, "outboundTag": "direct"}));
        }
        config["outbounds"]
            .as_array_mut()
            .ok_or("Invalid outbound config")?
            .push(json!({"tag": "block", "protocol": "blackhole"}));
        rules.push(tail_rule());
        let strategy = if routing.domain_strategy.is_empty() {
            "IPIfNonMatch"
        } else {
            routing.domain_strategy.as_str()
        };
        config["routing"] = json!({"domainStrategy": strategy, "rules": rules});
        return Ok(config);
    }
    let bypass = bypass.clone().validated()?;
    if bypass.bittorrent {
        rules.push(json!({"type": "field", "protocol": ["bittorrent"], "outboundTag": "direct"}));
    }
    let domains: Vec<String> = bypass
        .entries
        .iter()
        .filter(|e| !is_ip_entry(e))
        .map(|e| {
            if e.starts_with("geosite:") {
                e.clone()
            } else if is_wildcard(e) {
                format!("regexp:^{}$", e.replace('.', "\\.").replace('*', ".*"))
            } else {
                format!("domain:{e}")
            }
        })
        .collect();
    if !domains.is_empty() {
        // Excluded domains must be dialed by name over IPv4: many networks have no IPv6, and the TUN accepts the
        // handshake locally, so a direct IPv6 dial that fails would never fall back to IPv4 in the browser.
        config["inbounds"][0]["sniffing"]["routeOnly"] = json!(false);
        let direct = config["outbounds"]
            .as_array_mut()
            .and_then(|o| o.last_mut())
            .ok_or("Invalid outbound config")?;
        direct["settings"] = json!({"domainStrategy": "UseIPv4"});
        // Resolve those names with our own DNS, sent out of the physical interface. Without it Xray falls back to the
        // system resolver, whose first server can be unreachable (e.g. Tailscale's IPv6 MagicDNS) and stalls ~30 s.
        // TCP, not UDP: a direct UDP socket cannot be bound to the physical interface by Xray's TUN on macOS
        // ("failed to set interface: invalid argument"), so UDP queries (and QUIC) from the direct outbound time out.
        config["dns"] =
            json!({"servers": ["tcp://1.1.1.1", "tcp://1.0.0.1"], "queryStrategy": "UseIPv4"});
        rules.insert(0, json!({"type": "field", "ip": ["1.1.1.1", "1.0.0.1"], "port": "53", "network": "tcp", "outboundTag": "direct"}));
    }
    let ips: Vec<&String> = bypass.entries.iter().filter(|e| is_ip_entry(e)).collect();
    if !domains.is_empty() {
        rules.push(json!({"type": "field", "domain": domains, "outboundTag": "direct"}));
    }
    if !ips.is_empty() {
        rules.push(json!({"type": "field", "ip": ips, "outboundTag": "direct"}));
    }
    // Everything else goes to the VPN via an explicit tail rule. A profile switch replaces the VPN outbound in place:
    // the helper first parks a "kill" rule behind it, removes the tail rule (so everything is blackholed), swaps the
    // outbound and restores the tail rule, so no step of the switch can send traffic around the tunnel.
    config["outbounds"]
        .as_array_mut()
        .ok_or("Invalid outbound config")?
        .push(json!({"tag": "block", "protocol": "blackhole"}));
    rules.push(tail_rule());
    config["routing"] = json!({"domainStrategy": "AsIs", "rules": rules});
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn builds_xhttp_client_and_keeps_local_proxy_private() {
        let link = "vless://12345678-1234-1234-1234-123456789abc@example.org:443?type=xhttp&security=tls&sni=example.org&path=%2Fvpn&mode=auto";
        let config = vless_xhttp_config(link, 10808).unwrap();
        assert_eq!(config["log"]["loglevel"], "warning");
        assert_eq!(config["inbounds"][0]["listen"], "127.0.0.1");
        assert_eq!(
            config["outbounds"][0]["streamSettings"]["xhttpSettings"]["path"],
            "/vpn"
        );
        assert_eq!(
            config["outbounds"][0]["settings"]["vnext"][0]["users"][0]["id"],
            "12345678-1234-1234-1234-123456789abc"
        );
    }
    #[test]
    fn applies_tls_and_xhttp_defaults_missing_from_share_links() {
        let link = "vless://12345678-1234-1234-1234-123456789abc@example.org:443?type=xhttp&security=tls&sni=example.org&path=%2F";
        let stream =
            &vless_xhttp_tun_config(link, "utun10").unwrap()["outbounds"][0]["streamSettings"];
        assert_eq!(stream["tlsSettings"]["alpn"], json!(["h2"]));
        assert_eq!(stream["tlsSettings"]["fingerprint"], "firefox");
        assert_eq!(stream["xhttpSettings"]["mode"], "stream-one");
        assert_eq!(stream["xhttpSettings"]["xPaddingBytes"], "100-1000");
        assert_eq!(stream["xhttpSettings"]["xmux"]["maxConcurrency"], "16-32");
        assert!(vless_xhttp_config(&format!("{link}&fp=golang"), 10808).is_err());
        assert!(vless_xhttp_config(&format!("{link}&fp=chrome"), 10808).is_ok());
        let explicit = format!("{link}&mode=packet-up");
        let stream =
            &vless_xhttp_config(&explicit, 10808).unwrap()["outbounds"][0]["streamSettings"];
        assert_eq!(stream["xhttpSettings"]["mode"], "packet-up");
    }
    #[test]
    fn rejects_unsupported_or_ambiguous_parameters() {
        let base =
            "vless://12345678-1234-1234-1234-123456789abc@example.org:443?type=xhttp&security=tls";
        assert!(vless_xhttp_config(&format!("{base}&security=none"), 10808).is_err());
        assert!(vless_xhttp_config(&format!("{base}&allowInsecure=1"), 10808).is_err());
        assert!(vless_xhttp_config(base, 0).is_err());
    }
    const TCP_LINK: &str =
        "vless://11111111-2222-3333-4444-555555555555@a.example.com:443?type=tcp&security=tls";
    const XHTTP_LINK: &str = "vless://11111111-2222-3333-4444-555555555555@a.example.com:8443?type=xhttp&security=tls&fp=safari&sni=a.example.com&alpn=h2&encryption=none&mode=stream-one&path=%2Fx";
    const FRAGMENT_FM: &str = r#"{"tcp":[{"type":"fragment","settings":{"packets":"tlshello","length":"130","delay":"0","maxSplit":"2"}}]}"#;
    fn percent(text: &str) -> String {
        percent_encoding::utf8_percent_encode(text, percent_encoding::NON_ALPHANUMERIC).to_string()
    }
    #[test]
    fn builds_tls_tcp_client_from_share_link() {
        let link = "vless://11111111-2222-3333-4444-555555555555@a.example.com:443?type=tcp&security=tls&flow=xtls-rprx-vision&fp=edge&sni=a.example.com&alpn=h2&encryption=none&allowInsecure=0&insecure=0&mode=stream-one&path=%2F#One";
        assert_eq!(
            vless_config(link, 10808).unwrap(),
            json!({
                "log": {"loglevel": "warning"},
                "inbounds": [{"listen": "127.0.0.1", "port": 10808, "protocol": "socks", "settings": {"udp": true}}],
                "outbounds": [{
                    "protocol": "vless",
                    "settings": {"vnext": [{"address": "a.example.com", "port": 443, "users": [{"id": "11111111-2222-3333-4444-555555555555", "encryption": "none", "flow": "xtls-rprx-vision"}]}]},
                    "streamSettings": {"network": "tcp", "security": "tls", "tlsSettings": {"serverName": "a.example.com", "alpn": ["h2"], "fingerprint": "edge"}}
                }]
            })
        );
    }
    #[test]
    fn tls_tcp_defaults_and_accepts_noop_parameters() {
        let config = vless_config(TCP_LINK, 10808).unwrap();
        assert_eq!(
            config["outbounds"][0]["settings"]["vnext"][0]["users"][0]["flow"],
            ""
        );
        assert_eq!(
            config["outbounds"][0]["streamSettings"]["tlsSettings"],
            json!({"serverName": "a.example.com", "alpn": ["h2", "http/1.1"], "fingerprint": "firefox"})
        );
        assert!(config["outbounds"][0]["streamSettings"]
            .get("finalmask")
            .is_none());
        for extra in [
            "&headerType=",
            "&headerType=none",
            "&path=",
            "&path=%2F",
            "&mode=packet-up",
            "&allowInsecure=",
            "&allowInsecure=false",
            "&insecure=0",
        ] {
            assert!(
                vless_config(&format!("{TCP_LINK}{extra}"), 10808).is_ok(),
                "{extra}"
            );
        }
    }
    #[test]
    fn tls_tcp_rejects_unsupported_and_duplicate_parameters() {
        for extra in [
            "&headerType=http",
            "&path=%2Fx",
            "&path=vpn",
            "&flow=xtls-rprx-direct",
            "&fp=golang",
            "&encryption=aes-128-gcm",
            "&host=a.example.com",
            "&extra=%7B%7D",
            "&sni=a.example.com&sni=a.example.com",
            "&mode=stream-one&mode=stream-one",
            "&allowInsecure=0&allowInsecure=0",
            "&allowInsecure=1",
            "&insecure=true",
            "&fm=%7B%7D",
        ] {
            assert!(
                vless_config(&format!("{TCP_LINK}{extra}"), 10808).is_err(),
                "{extra} accepted"
            );
        }
        assert!(vless_config(&TCP_LINK.replace("security=tls", "security=none"), 10808).is_err());
        assert!(vless_config(&TCP_LINK.replace("1111-2222", "1111-222"), 10808).is_err());
        assert!(vless_config(TCP_LINK, 0).is_err());
    }
    #[test]
    fn tls_builders_accept_only_non_insecure_flag_values() {
        for flag in [
            "allowInsecure=1",
            "allowInsecure=true",
            "insecure=1",
            "insecure=yes",
        ] {
            assert!(
                vless_config(&format!("{TCP_LINK}&{flag}"), 10808).is_err(),
                "{flag}"
            );
            assert!(
                vless_config(&format!("{XHTTP_LINK}&{flag}"), 10808).is_err(),
                "{flag}"
            );
        }
        for flag in [
            "allowInsecure=0&insecure=false",
            "allowInsecure=false",
            "insecure=",
        ] {
            assert!(
                vless_config(&format!("{TCP_LINK}&{flag}"), 10808).is_ok(),
                "{flag}"
            );
            assert!(
                vless_config(&format!("{XHTTP_LINK}&{flag}"), 10808).is_ok(),
                "{flag}"
            );
        }
    }
    #[test]
    fn xhttp_extra_xmux_overrides_defaults_and_drops_max_concurrency() {
        let link = format!(
            "{XHTTP_LINK}&allowInsecure=0&insecure=0&extra={}",
            percent(r#"{"xmux":{"maxConnections":3,"hMaxReusableSecs":"1140-1260"}}"#)
        );
        assert_eq!(
            vless_config(&link, 10808).unwrap()["outbounds"][0],
            json!({
                "protocol": "vless",
                "settings": {"vnext": [{"address": "a.example.com", "port": 8443, "users": [{"id": "11111111-2222-3333-4444-555555555555", "encryption": "none"}]}]},
                "streamSettings": {
                    "network": "xhttp",
                    "security": "tls",
                    "tlsSettings": {"serverName": "a.example.com", "alpn": ["h2"], "fingerprint": "safari"},
                    "xhttpSettings": {
                        "path": "/x",
                        "mode": "stream-one",
                        "xPaddingBytes": "100-1000",
                        "xmux": {"maxConnections": 3, "cMaxReuseTimes": 0, "hMaxRequestTimes": "600-900", "hMaxReusableSecs": "1140-1260", "hKeepAlivePeriod": 0}
                    }
                }
            })
        );
        let link = format!(
            "{XHTTP_LINK}&allowInsecure=0&insecure=0&extra={}",
            percent(r#"{"xmux":{"maxConnections":1,"maxReuseTimes":0}}"#)
        );
        let config = vless_config(&link, 10808).unwrap();
        assert_eq!(
            config["outbounds"][0]["streamSettings"]["xhttpSettings"]["xmux"],
            json!({"maxConnections": 1, "cMaxReuseTimes": 0, "hMaxRequestTimes": "600-900", "hMaxReusableSecs": "1800-3000", "hKeepAlivePeriod": 0})
        );
    }
    #[test]
    fn xhttp_extra_accepts_empty_and_in_range_xmux_values() {
        for extra in [
            "{}",
            r#"{"xmux":{}}"#,
            r#"{"xmux":{"maxConcurrency":"4","maxConnections":0}}"#,
            r#"{"xmux":{"maxConnections":"0-3"}}"#,
            r#"{"xmux":{"maxConnections":3,"cMaxReuseTimes":"5-9","hKeepAlivePeriod":"0"}}"#,
        ] {
            assert!(
                vless_config(&format!("{XHTTP_LINK}&extra={}", percent(extra)), 10808).is_ok(),
                "{extra}"
            );
        }
        let config = vless_config(
            &format!(
                "{XHTTP_LINK}&extra={}",
                percent(r#"{"xmux":{"maxConcurrency":"4","maxConnections":0}}"#)
            ),
            10808,
        )
        .unwrap();
        assert_eq!(
            config["outbounds"][0]["streamSettings"]["xhttpSettings"]["xmux"]["maxConcurrency"],
            "4"
        );
        let config = vless_config(
            &format!(
                "{XHTTP_LINK}&extra={}",
                percent(r#"{"xmux":{"maxConnections":"0-3"}}"#)
            ),
            10808,
        )
        .unwrap();
        assert!(
            config["outbounds"][0]["streamSettings"]["xhttpSettings"]["xmux"]
                .get("maxConcurrency")
                .is_none()
        );
    }
    #[test]
    fn xhttp_extra_rejects_anything_outside_the_xmux_limits() {
        for extra in [
            r#"{"downloadSettings":{"address":"a.example.com"}}"#,
            r#"{"xmux":{"maxConnections":3},"downloadSettings":{}}"#,
            r#"{"xmux":{"unknown":1}}"#,
            r#"{"xmux":{"maxConnections":-1}}"#,
            r#"{"xmux":{"maxConnections":1.5}}"#,
            r#"{"xmux":{"maxConnections":true}}"#,
            r#"{"xmux":{"maxConnections":"+3"}}"#,
            r#"{"xmux":{"maxConnections":"3-"}}"#,
            r#"{"xmux":{"hKeepAlivePeriod":"1-2-3"}}"#,
            r#"{"xmux":{"hMaxReusableSecs":"2000-1000"}}"#,
            r#"{"xmux":{"maxReuseTimes":1,"cMaxReuseTimes":2}}"#,
            r#"{"xmux":{"maxConcurrency":"4","maxConnections":2}}"#,
            r#"{"xmux":"16-32"}"#,
            "[]",
            "",
            "not json",
        ] {
            assert!(
                vless_config(&format!("{XHTTP_LINK}&extra={}", percent(extra)), 10808).is_err(),
                "{extra} accepted"
            );
        }
    }
    #[test]
    fn finalmask_is_tcp_fragment_only_and_lands_in_stream_settings() {
        let expected = json!({"tcp": [{"type": "fragment", "settings": {"packets": "tlshello", "length": "130", "delay": "0", "maxSplit": "2"}}]});
        let link = format!("{TCP_LINK}&fm={}", percent(FRAGMENT_FM));
        assert_eq!(
            vless_config(&link, 10808).unwrap()["outbounds"][0]["streamSettings"]["finalmask"],
            expected
        );
        let link = format!("{XHTTP_LINK}&fm={}", percent(FRAGMENT_FM));
        assert_eq!(
            vless_config(&link, 10808).unwrap()["outbounds"][0]["streamSettings"]["finalmask"],
            expected
        );
        assert!(vless_config(
            &format!("{TCP_LINK}&fm={}", percent(r#"{"tcp":[]}"#)),
            10808
        )
        .is_ok());
        for fm in [
            r#"{"tcp":[{"type":"noise","settings":{"packets":"1-3"}}]}"#,
            r#"{"udp":[{"type":"fragment","settings":{}}]}"#,
            r#"{"tcp":[{"type":"fragment","settings":{"packets":"tlshello","sniff":"1"}}]}"#,
            r#"{"tcp":[{"type":"fragment","settings":{"packets":1}}]}"#,
            r#"{"tcp":[{"type":"fragment","settings":{"packets":"tlshello"},"extra":1}]}"#,
            r#"{"tcp":[{"type":"fragment"}]}"#,
            r#"{"tcp":{"type":"fragment"}}"#,
            r#"{"tcp":[],"udp":[]}"#,
            "not json",
        ] {
            assert!(
                vless_config(&format!("{TCP_LINK}&fm={}", percent(fm)), 10808).is_err(),
                "{fm} accepted"
            );
            assert!(
                vless_config(&format!("{XHTTP_LINK}&fm={}", percent(fm)), 10808).is_err(),
                "{fm} accepted"
            );
        }
    }
    #[test]
    fn tls_tcp_link_builds_the_tun_vpn_outbound() {
        let config = vless_xhttp_tun_config(TCP_LINK, "utun10").unwrap();
        assert_eq!(config["outbounds"][0]["tag"], "vpn-out");
        assert_eq!(config["outbounds"][0]["streamSettings"]["network"], "tcp");
        assert!(config["outbounds"][0]["streamSettings"]
            .get("xhttpSettings")
            .is_none());
    }
    #[test]
    fn builds_reality_tun_and_rejects_invalid_keys() {
        let link="vless://12345678-1234-1234-1234-123456789abc@example.org:443?type=tcp&security=reality&sni=www.microsoft.com&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&sid=01234567&fp=chrome&spx=%2F&flow=xtls-rprx-vision";
        let config = vless_xhttp_tun_config(link, "utun10").unwrap();
        assert_eq!(config["log"]["loglevel"], "warning");
        assert!(config["log"].get("access").is_none());
        let verbose = vless_tun_config_with_options(
            link,
            "utun10",
            None,
            true,
            Some(&ApiListen::Tcp(18085)),
            &Bypass::default(),
        )
        .unwrap();
        assert_eq!(verbose["log"]["loglevel"], "info");
        assert_eq!(verbose["log"]["access"], "");
        assert_eq!(verbose["api"]["listen"], "127.0.0.1:18085");
        assert_eq!(
            verbose["api"]["services"],
            json!(["StatsService", "HandlerService", "RoutingService"])
        );
        assert_eq!(verbose["policy"]["system"]["statsOutboundDownlink"], true);
        assert!(config.get("api").is_none());
        let custom = Bypass {
            bittorrent: false,
            entries: vec![
                "*.Example.org".into(),
                " 10.1.0.0/16 ".into(),
                "2001:db8::/32".into(),
                "example.org".into(),
            ],
        };
        let routed =
            vless_tun_config_with_options(link, "utun10", None, false, None, &custom).unwrap();
        let rules = routed["routing"]["rules"].as_array().unwrap();
        assert_eq!(rules.len(), 4);
        // The last rule sends the rest to the VPN; a blackhole outbound exists for the switch procedure.
        assert_eq!(rules[3]["ruleTag"], "tail");
        assert_eq!(rules[3]["outboundTag"], "vpn-out");
        assert!(routed["routing"].get("balancers").is_none());
        assert_eq!(kill_rule()["outboundTag"], "block");
        assert!(routed["outbounds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["tag"] == "block" && o["protocol"] == "blackhole"));
        assert_eq!(rules[0]["ip"], json!(["1.1.1.1", "1.0.0.1"]));
        assert_eq!(rules[1]["domain"], json!(["domain:example.org"]));
        assert_eq!(rules[2]["ip"], json!(["10.1.0.0/16", "2001:db8::/32"]));
        assert!(config["routing"]["rules"][0]["protocol"] == json!(["bittorrent"]));
        // Domain exclusions switch sniffing to destination override and the direct outbound to IPv4.
        assert_eq!(routed["inbounds"][0]["sniffing"]["routeOnly"], false);
        assert_eq!(
            routed["outbounds"]
                .as_array()
                .unwrap()
                .iter()
                .find(|o| o["tag"] == "direct")
                .unwrap()["settings"]["domainStrategy"],
            "UseIPv4"
        );
        assert_eq!(config["inbounds"][0]["sniffing"]["routeOnly"], true);
        assert_eq!(
            routed["dns"]["servers"],
            json!(["tcp://1.1.1.1", "tcp://1.0.0.1"])
        );
        assert_eq!(routed["routing"]["rules"][0]["network"], "tcp");
        assert_eq!(routed["routing"]["rules"][0]["port"], "53");
        assert_eq!(routed["routing"]["rules"][0]["outboundTag"], "direct");
        assert!(config.get("dns").is_none());
        let ip_only = vless_tun_config_with_options(
            link,
            "utun10",
            None,
            false,
            None,
            &Bypass {
                bittorrent: true,
                entries: vec!["10.0.0.0/8".into()],
            },
        )
        .unwrap();
        assert_eq!(ip_only["inbounds"][0]["sniffing"]["routeOnly"], true);
        // Wildcards become regexp rules; `*.domain` stays a plain domain rule.
        let wild = Bypass {
            bittorrent: false,
            entries: vec![
                "*.Example.com".into(),
                "video*.cdn.example.org".into(),
                "*.google.*".into(),
            ],
        }
        .validated()
        .unwrap();
        assert_eq!(
            wild.entries,
            vec!["example.com", "video*.cdn.example.org", "*.google.*"]
        );
        let wr = vless_tun_config_with_options(link, "utun10", None, false, None, &wild).unwrap();
        assert_eq!(
            wr["routing"]["rules"][1]["domain"],
            json!([
                "domain:example.com",
                "regexp:^video.*\\.cdn\\.example\\.org$",
                "regexp:^.*\\.google\\..*$"
            ])
        );
        // A whole zone: `*.ru` matches every .ru name (a bare `ru` is still rejected).
        let zone = Bypass {
            bittorrent: false,
            entries: vec!["*.RU".into()],
        }
        .validated()
        .unwrap();
        assert_eq!(zone.entries, vec!["*.ru"]);
        let zr = vless_tun_config_with_options(link, "utun10", None, false, None, &zone).unwrap();
        assert_eq!(
            zr["routing"]["rules"][1]["domain"],
            json!(["regexp:^.*\\.ru$"])
        );
        assert!(Bypass {
            bittorrent: true,
            entries: vec!["ru".into()]
        }
        .validated()
        .is_err());
        // geoip / geosite lists pass through to Xray untouched.
        let geo = Bypass {
            bittorrent: false,
            entries: vec![
                "GeoSite:TLD-RU".into(),
                "geosite:category-gov-ru".into(),
                "geoip:ru".into(),
                "geoip:private".into(),
                "10.0.0.0/8".into(),
            ],
        }
        .validated()
        .unwrap();
        let gr = vless_tun_config_with_options(link, "utun10", None, false, None, &geo).unwrap();
        assert_eq!(
            gr["routing"]["rules"][1]["domain"],
            json!(["geosite:tld-ru", "geosite:category-gov-ru"])
        );
        assert_eq!(
            gr["routing"]["rules"][2]["ip"],
            json!(["geoip:ru", "geoip:private", "10.0.0.0/8"])
        );
        for bad in ["geoip:", "geosite:a b", "geoip:ru/x", "geo:ru"] {
            assert!(
                Bypass {
                    bittorrent: true,
                    entries: vec![bad.into()]
                }
                .validated()
                .is_err(),
                "{bad}"
            );
        }
        for bad in ["*", "**.com", "a**b.com", "*.*", "exa mple.*"] {
            assert!(
                Bypass {
                    bittorrent: true,
                    entries: vec![bad.into()]
                }
                .validated()
                .is_err(),
                "{bad}"
            );
        }
        for bad in [
            "bad entry",
            "a..b",
            "-x.com",
            "10.0.0.0/33",
            "localhost",
            "1.2.3.4/x",
        ] {
            assert!(
                Bypass {
                    bittorrent: true,
                    entries: vec![bad.into()]
                }
                .validated()
                .is_err(),
                "{bad}"
            );
        }
        assert_eq!(
            config["outbounds"][0]["streamSettings"]["security"],
            "reality"
        );
        assert_eq!(
            config["outbounds"][0]["settings"]["vnext"][0]["users"][0]["flow"],
            "xtls-rprx-vision"
        );
        assert!(vless_config(&link.replace("sid=01234567", "sid=xyz"), 10808).is_err());
        assert!(vless_config(
            &link.replace("pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "pbk=bad"),
            10808
        )
        .is_err());
    }
    #[test]
    fn api_listens_on_a_private_unix_socket_or_a_loopback_port() {
        let link = "vless://12345678-1234-1234-1234-123456789abc@example.org:443?type=xhttp&security=tls&sni=example.org&path=%2F";
        let build = |api: Option<&ApiListen>| {
            vless_tun_config_with_options(link, "utun10", None, false, api, &Bypass::default())
        };
        let path = "/Library/Application Support/VpnClientHelper/api.sock";
        let unix = build(Some(&ApiListen::Unix(path.into()))).unwrap();
        assert_eq!(
            unix["api"],
            json!({"tag": "api", "listen": format!("{path},0600"), "services": ["StatsService", "HandlerService", "RoutingService"]})
        );
        assert_eq!(
            unix["policy"]["system"],
            json!({"statsOutboundUplink": true, "statsOutboundDownlink": true})
        );
        // No TCP address of the API (and no `unix:` prefix, which Xray rejects) anywhere in the config.
        let text = unix.to_string();
        assert!(
            !text.contains("127.0.0.1") && !text.contains("unix:"),
            "{text}"
        );
        // The TCP variant is the previous config, and differs from the unix one only in the listen address.
        let tcp = build(Some(&ApiListen::Tcp(18085))).unwrap();
        assert_eq!(
            tcp["api"],
            json!({"tag": "api", "listen": "127.0.0.1:18085", "services": ["StatsService", "HandlerService", "RoutingService"]})
        );
        let mut same = unix.clone();
        same["api"]["listen"] = json!("127.0.0.1:18085");
        assert_eq!(same, tcp);
        let none = build(None).unwrap();
        assert!(
            none.get("api").is_none()
                && none.get("stats").is_none()
                && none.get("policy").is_none()
        );
        // Longest accepted path: 103 bytes together with the mode suffix.
        let longest = format!("/{}", "a".repeat(API_SOCKET_PATH_MAX - 6));
        assert_eq!(
            ApiListen::Unix(longest.clone())
                .listen_value()
                .unwrap()
                .len(),
            API_SOCKET_PATH_MAX
        );
        for bad in [
            format!("{longest}a"),
            format!("/{}", "я".repeat(49)),
            "api.sock".into(),
            "./api.sock".into(),
            "unix:/tmp/api.sock".into(),
            String::new(),
            "/tmp/a,b.sock".into(),
            "/tmp/api.sock,0666".into(),
            "/tmp/a\nb.sock".into(),
            "/tmp/a\0b.sock".into(),
        ] {
            assert!(
                build(Some(&ApiListen::Unix(bad.clone()))).is_err(),
                "{bad:?}"
            );
        }
        assert!(build(Some(&ApiListen::Unix("/tmp/with space/api.sock".into()))).is_ok());
    }
    #[test]
    fn chains_reality_through_xhttp_relay() {
        let reality = "vless://12345678-1234-1234-1234-123456789abc@example.org:443?type=tcp&security=reality&sni=www.apple.com&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&sid=01234567&fp=chrome";
        let relay = "vless://12345678-1234-1234-1234-123456789abc@relay.example:8443?type=xhttp&security=tls&sni=relay.example&path=%2F";
        let config = vless_tun_config_with_relay(reality, "utun10", Some(relay)).unwrap();
        assert_eq!(
            config["outbounds"][0]["streamSettings"]["sockopt"]["dialerProxy"],
            "vpn-relay"
        );
        assert_eq!(config["outbounds"][1]["tag"], "vpn-relay");
        assert_eq!(config["outbounds"][1]["streamSettings"]["network"], "xhttp");
    }
    #[test]
    fn reality_accepts_noop_defaults_and_names_unsupported_parameters() {
        let link="vless://12345678-1234-1234-1234-123456789abc@example.org:443?type=tcp&security=reality&sni=www.microsoft.com&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&sid=01234567&fp=chrome&spx=%2F&flow=xtls-rprx-vision";
        assert!(vless_config(
            &format!("{link}&headerType=none&packetEncoding=xudp&allowInsecure=0"),
            10808
        )
        .is_ok());
        assert!(vless_config(&format!("{link}&headerType=http"), 10808).is_err());
        let err = vless_config(&format!("{link}&pqv=secret"), 10808).unwrap_err();
        assert!(err.contains("pqv") && !err.contains("secret"));
    }
    #[test]
    fn reality_subscription_supports_xhttp_and_grpc() {
        let base = "vless://12345678-1234-1234-1234-123456789abc@example.org:443?security=reality&sni=example.org&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&sid=01234567&fp=firefox&spx=%2F&support-x25519mlkem768=true";
        let extra = percent(
            r#"{"mode":"auto","xPaddingBytes":"100-1000","xmux":{"maxConcurrency":"16-32","maxConnections":0}}"#,
        );
        let xhttp = vless_config(
            &format!(
                "{base}&type=xhttp&path=%2Ftest&mode=auto&x_padding_bytes=100-1000&extra={extra}"
            ),
            10808,
        )
        .unwrap();
        assert_eq!(
            xhttp["outbounds"][0]["streamSettings"]["xhttpSettings"]["mode"],
            "auto"
        );
        assert_eq!(
            xhttp["outbounds"][0]["streamSettings"]["xhttpSettings"]["xPaddingBytes"],
            "100-1000"
        );
        let grpc = vless_config(&format!("{base}&type=grpc&serviceName=test"), 10808).unwrap();
        assert_eq!(
            grpc["outbounds"][0]["streamSettings"]["grpcSettings"]["serviceName"],
            "test"
        );
        assert!(vless_config(
            &format!(
                "{base}&type=xhttp&mode=auto&extra={}",
                percent(r#"{"mode":"stream-one"}"#)
            ),
            10808
        )
        .is_err());
    }
    #[test]
    fn builds_hysteria2_tun_and_rejects_bad_links() {
        let link = "hysteria2://secret%3Aauth@example.org:443/?sni=example.org&insecure=0";
        let config = vless_xhttp_tun_config(link, "utun10").unwrap();
        assert_eq!(config["outbounds"][0]["protocol"], "hysteria");
        assert_eq!(config["outbounds"][0]["settings"]["version"], 2);
        assert_eq!(
            config["outbounds"][0]["streamSettings"]["hysteriaSettings"]["auth"],
            "secret:auth"
        );
        assert_eq!(
            config["outbounds"][0]["streamSettings"]["tlsSettings"]["serverName"],
            "example.org"
        );
        assert_eq!(
            config["outbounds"][0]["streamSettings"]["tlsSettings"]["alpn"],
            json!(["h3"])
        );
        assert!(vless_config(&link.replace("insecure=0", "obfs=salamander"), 10808).is_err());
        assert!(vless_config("hysteria2://@example.org:443", 10808).is_err());
    }
    #[test]
    fn chains_hysteria_through_vless_xhttp_relay() {
        let h = "hysteria2://secret@example.org:443/?sni=example.org";
        let relay = "vless://12345678-1234-1234-1234-123456789abc@relay.example:443?type=xhttp&security=tls&sni=relay.example&path=%2Fvpn";
        let config = vless_tun_config_with_relay(h, "utun10", Some(relay)).unwrap();
        assert_eq!(
            config["outbounds"][0]["streamSettings"]["sockopt"]["dialerProxy"],
            "vpn-relay"
        );
        assert_eq!(config["outbounds"][1]["protocol"], "vless");
        assert_eq!(config["outbounds"][1]["streamSettings"]["network"], "xhttp");
        assert!(
            vless_tun_config_with_relay(h, "utun10", Some("hysteria2://bad@relay:443")).is_err()
        );
    }
}

#[cfg(test)]
mod socks_tests {
    use super::*;
    #[test]
    fn loopback_socks_link_becomes_the_vpn_outbound_of_the_tun_config() {
        let config = vless_tun_config_with_options(
            "socks5://127.0.0.1:19999",
            "utun10",
            None,
            false,
            Some(&ApiListen::Tcp(18000)),
            &Bypass::default(),
        )
        .unwrap();
        let out = &config["outbounds"][0];
        assert_eq!(
            (
                out["tag"].as_str(),
                out["protocol"].as_str(),
                out["settings"]["port"].as_u64()
            ),
            (Some("vpn-out"), Some("socks"), Some(19999))
        );
        assert!(
            vless_config("socks5://10.0.0.1:1080", 10808).is_err(),
            "only loopback is allowed"
        );
        assert!(vless_config("socks5://127.0.0.1", 10808).is_err());
    }
    #[test]
    fn socks_link_without_credentials_has_no_user_in_the_outbound() {
        let config = vless_config("socks5://127.0.0.1:19999", 10808).unwrap();
        assert_eq!(
            config["outbounds"][0]["settings"],
            json!({"address":"127.0.0.1","port":19999})
        );
    }
    #[test]
    fn socks_link_credentials_go_into_the_outbound() {
        let config = vless_config("socks5://0011aabb:ccdd%40eeff@127.0.0.1:19999", 10808).unwrap();
        assert_eq!(
            config["outbounds"][0]["settings"],
            json!({"address":"127.0.0.1","port":19999,"user":"0011aabb","pass":"ccdd@eeff"})
        );
        let tun = vless_tun_config_with_options(
            "socks5://u:p@127.0.0.1:19999",
            "utun10",
            None,
            false,
            Some(&ApiListen::Tcp(18000)),
            &Bypass::default(),
        )
        .unwrap();
        assert_eq!(
            (
                tun["outbounds"][0]["tag"].as_str(),
                tun["outbounds"][0]["settings"]["user"].as_str(),
                tun["outbounds"][0]["settings"]["pass"].as_str()
            ),
            (Some("vpn-out"), Some("u"), Some("p"))
        );
        assert!(
            vless_config("socks5://u:p@10.0.0.1:1080", 10808).is_err(),
            "credentials do not lift the loopback restriction"
        );
        assert!(vless_config("socks5://u:p@localhost:1080", 10808).is_err());
        assert!(
            vless_config("socks5://u@127.0.0.1:1080", 10808).is_err(),
            "user without password"
        );
        assert!(
            vless_config("socks5://:p@127.0.0.1:1080", 10808).is_err(),
            "password without user"
        );
    }
    #[test]
    fn subscription_routing_block_overrides_base_routing() {
        let link = "vless://12345678-1234-1234-1234-123456789abc@example.org:443?type=tcp&security=reality&sni=www.microsoft.com&pbk=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA&sid=01234567&fp=chrome&spx=%2F&flow=xtls-rprx-vision";
        let routing = RoutingBlock {
            address: " https://77.88.8.8/dns-query ".into(),
            domains: vec![
                "domain:ru".into(),
                "domain:vk.com".into(),
                "domain:ru".into(),
            ],
            ips: vec!["geoip:private".into(), "geoip:ru".into()],
            domain_strategy: "IPIfNonMatch".into(),
        }
        .validated()
        .unwrap();
        assert_eq!(routing.domains, vec!["domain:ru", "domain:vk.com"]);
        let bypass = Bypass {
            bittorrent: true,
            entries: vec!["example.com".into(), "10.0.0.0/8".into()],
        };
        let config = vless_tun_config_with_routing(
            link,
            "utun10",
            None,
            false,
            None,
            &bypass,
            Some(&routing),
        )
        .unwrap();
        assert_eq!(config["routing"]["domainStrategy"], "IPIfNonMatch");
        let rules = config["routing"]["rules"].as_array().unwrap();
        // Base bypass rules (BitTorrent, example.com, 10.0.0.0/8) are replaced by the subscription block.
        assert!(rules.iter().all(|r| r["protocol"] != json!(["bittorrent"])));
        assert!(rules
            .iter()
            .any(|r| r["domain"] == json!(["domain:ru", "domain:vk.com"])
                && r["outboundTag"] == "direct"));
        assert!(rules.iter().any(
            |r| r["ip"] == json!(["geoip:private", "geoip:ru"]) && r["outboundTag"] == "direct"
        ));
        assert_eq!(rules.last().unwrap()["ruleTag"], "tail");
        assert_eq!(rules.last().unwrap()["outboundTag"], "vpn-out");
        assert_eq!(
            config["dns"]["servers"][0]["address"],
            "https://77.88.8.8/dns-query"
        );
        assert_eq!(
            config["dns"]["servers"][0]["domains"],
            json!(["domain:ru", "domain:vk.com"])
        );
        assert_eq!(config["inbounds"][0]["sniffing"]["routeOnly"], false);
        assert_eq!(
            config["outbounds"]
                .as_array()
                .unwrap()
                .iter()
                .find(|o| o["tag"] == "direct")
                .unwrap()["settings"]["domainStrategy"],
            "UseIPv4"
        );
        // A block with only the pasted address/domains fields validates too.
        let minimal: RoutingBlock = serde_json::from_str(
            r#"{"address":"https://77.88.8.8/dns-query","domains":["domain:ru"]}"#,
        )
        .unwrap();
        assert!(minimal.validated().is_ok());
        assert!(RoutingBlock {
            address: "not a url".into(),
            ..Default::default()
        }
        .validated()
        .is_err());
        assert!(RoutingBlock {
            ips: vec!["not-an-ip".into()],
            ..Default::default()
        }
        .validated()
        .is_err());
        assert!(RoutingBlock {
            domain_strategy: "Bad".into(),
            ..Default::default()
        }
        .validated()
        .is_err());
        assert!(RoutingBlock::default().validated().is_err());
    }

    #[test]
    fn direct_proxy_config_binds_the_physical_interface_and_no_vpn() {
        let config = direct_proxy_config(10809, Some("en0")).unwrap();
        assert_eq!(config["inbounds"][0]["port"], 10809);
        assert_eq!(config["outbounds"].as_array().unwrap().len(), 1);
        assert_eq!(config["outbounds"][0]["protocol"], "freedom");
        assert_eq!(config["outbounds"][0]["streamSettings"]["sockopt"]["interface"], "en0");
        // Windows adapter names with spaces and Cyrillic are fine; tunnel adapters are refused.
        let win = direct_proxy_config(10809, Some("Беспроводная сеть")).unwrap();
        assert_eq!(win["outbounds"][0]["streamSettings"]["sockopt"]["interface"], "Беспроводная сеть");
        assert!(direct_proxy_config(10809, Some("utun10")).is_err());
        assert!(direct_proxy_config(10809, Some("VPNClient")).is_err());
        assert!(direct_proxy_config(10809, Some("en0\nrm")).is_err());
        assert!(direct_proxy_config(10809, Some("  ")).is_err());
        assert!(direct_proxy_config(0, Some("en0")).is_err());
        // Without an interface nothing is bound.
        let free = direct_proxy_config(10809, None).unwrap();
        assert!(free["outbounds"][0]["streamSettings"]["sockopt"].get("interface").is_none());
    }

    #[test]
    fn browser_proxy_config_listens_on_loopback_with_bypass_and_no_tun() {
        let link = "vless://11111111-2222-3333-4444-555555555555@a.example.com:8443?type=xhttp&security=tls&fp=safari&sni=a.example.com&alpn=h2&encryption=none&mode=stream-one&path=%2Fx";
        let bypass = Bypass {
            bittorrent: true,
            entries: vec!["example.ru".into(), "geoip:ru".into()],
        };
        let config = vless_proxy_config(link, None, 10809, &bypass, None).unwrap();
        let inbounds = config["inbounds"].as_array().unwrap();
        assert_eq!(inbounds.len(), 1);
        assert_eq!(inbounds[0]["protocol"], "mixed");
        assert_eq!(inbounds[0]["listen"], "127.0.0.1");
        assert_eq!(inbounds[0]["port"], 10809);
        assert!(!config.to_string().contains("\"tun\""));
        // The VPN outbound is the tagged first outbound; exclusions go direct, everything else to the VPN.
        assert_eq!(config["outbounds"][0]["tag"], "vpn-out");
        let rules = config["routing"]["rules"].as_array().unwrap();
        assert!(rules.iter().any(|r| r["outboundTag"] == "direct" && r["domain"].to_string().contains("domain:example.ru")));
        assert_eq!(rules.last().unwrap()["outboundTag"], "vpn-out");
        assert!(vless_proxy_config(link, None, 0, &bypass, None).is_err());
    }
}
