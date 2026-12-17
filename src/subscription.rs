//! Подписка: https-ссылка, по которой приходит список конфигураций (открытым текстом или в base64).

use crate::profile::RoutingBlock;
use base64::{
    engine::general_purpose::{STANDARD_PAD_INDIFFERENT, URL_SAFE_PAD_INDIFFERENT},
    Engine,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    io::Read,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

const MAX_SUBSCRIPTION_BYTES: u64 = 1024 * 1024;
const SUBSCRIPTION_TIMEOUT: Duration = Duration::from_secs(20);
const SUBSCRIPTION_USER_AGENT: &str = "v2rayN/7.0";
const NOT_FOUND: &str = "Подписка не найдена";
const BAD_ID: &str = "Некорректный идентификатор подписки";
const NO_CONFIGS: &str = "В подписке нет поддерживаемых конфигураций";
static SUBSCRIPTION_LOCK: Mutex<()> = Mutex::new(());

/// Returns the subscription text as a list of links, decoding base64 when the body has no `://` in it.
pub fn decode_subscription(body: &str) -> Result<String, String> {
    if body.trim().contains("://") {
        return Ok(body.to_owned());
    }
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    [STANDARD_PAD_INDIFFERENT, URL_SAFE_PAD_INDIFFERENT]
        .iter()
        .find_map(|engine| String::from_utf8(engine.decode(&compact).ok()?).ok())
        .filter(|text| text.contains("://"))
        .ok_or_else(|| "Подписка не содержит ссылок и не декодируется из base64".to_owned())
}

/// `Some` only when the whole text is one `https://` token (a subscription link, not a share link).
pub fn subscription_url(text: &str) -> Option<&str> {
    let token = text.trim();
    (token.starts_with("https://") && !token.contains(char::is_whitespace)).then_some(token)
}

/// Downloads a subscription and returns its decoded text. The URL is a secret and never appears in errors,
/// so the messages here are fixed and reqwest's own error text is not forwarded.
pub fn fetch_subscription(url: &str) -> Result<String, String> {
    fetch_subscription_with_title(url).map(|(text, _, _)| text)
}

/// Like `fetch_subscription`, also returning the decoded `profile-title` header and the subscription routing block.
fn fetch_subscription_with_title(
    url: &str,
) -> Result<(String, Option<String>, Option<RoutingBlock>), String> {
    let (body, title, header_routing) = fetch_with_user_agent(url, SUBSCRIPTION_USER_AGENT)?;
    let header_block = header_routing.as_deref().and_then(parse_happ_routing);
    let mut routing = merge_routing(parse_routing_json(&body), header_block);
    if body.trim_start().starts_with('[') || body.trim_start().starts_with('{') {
        let (fallback, fallback_title, fallback_routing) =
            fetch_with_user_agent(url, "vpn-client/1.0")?;
        if routing.is_none() {
            routing = merge_routing(
                parse_routing_json(&fallback),
                fallback_routing.as_deref().and_then(parse_happ_routing),
            );
        }
        return Ok((
            decode_subscription(&fallback)?,
            fallback_title.or(title),
            routing,
        ));
    }
    Ok((decode_subscription(&body)?, title, routing))
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Extract the routing/DNS block from an Xray JSON config (or an array of them, taking the first with a block).
fn parse_routing_json(body: &str) -> Option<RoutingBlock> {
    let value: Value = serde_json::from_str(body).ok()?;
    let configs = match &value {
        Value::Array(items) => items.as_slice(),
        Value::Object(_) => std::slice::from_ref(&value),
        _ => return None,
    };
    for config in configs {
        let mut block = RoutingBlock::default();
        if let Some(servers) = config["dns"]["servers"].as_array() {
            for server in servers {
                let domains = strings(server.get("domains"));
                if !domains.is_empty() {
                    block.domains = domains;
                    block.address = server["address"].as_str().unwrap_or("").trim().to_owned();
                    break;
                }
            }
        }
        if let Some(routing) = config.get("routing") {
            block.domain_strategy = routing["domainStrategy"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_owned();
            if let Some(rules) = routing["rules"].as_array() {
                for rule in rules {
                    if rule["outboundTag"].as_str() != Some("direct") {
                        continue;
                    }
                    let domains = strings(rule.get("domain"));
                    if !domains.is_empty() {
                        for domain in domains {
                            if !block.domains.contains(&domain) {
                                block.domains.push(domain);
                            }
                        }
                    }
                    for ip in strings(rule.get("ip")) {
                        if !block.ips.contains(&ip) {
                            block.ips.push(ip);
                        }
                    }
                }
            }
        }
        if !block.is_empty() {
            return Some(block);
        }
    }
    None
}

/// Parse the `routing: happ://routing/onadd/<base64url JSON>` response header.
fn parse_happ_routing(header: &str) -> Option<RoutingBlock> {
    let encoded = header.trim().strip_prefix("happ://routing/onadd/")?;
    let bytes = URL_SAFE_PAD_INDIFFERENT.decode(encoded.trim()).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let block = RoutingBlock {
        address: String::new(),
        domains: strings(value.get("DirectSites")),
        ips: strings(value.get("DirectIp")),
        domain_strategy: value["DomainStrategy"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_owned(),
    };
    (!block.is_empty()).then_some(block)
}

/// Merge a header block into a JSON block, filling missing fields and adding any extra direct domains/IPs.
fn merge_routing(
    primary: Option<RoutingBlock>,
    header: Option<RoutingBlock>,
) -> Option<RoutingBlock> {
    match (primary, header) {
        (None, other) | (other, None) => other,
        (Some(mut a), Some(b)) => {
            if a.address.is_empty() {
                a.address = b.address;
            }
            for domain in b.domains {
                if !a.domains.contains(&domain) {
                    a.domains.push(domain);
                }
            }
            for ip in b.ips {
                if !a.ips.contains(&ip) {
                    a.ips.push(ip);
                }
            }
            if a.domain_strategy.is_empty() {
                a.domain_strategy = b.domain_strategy;
            }
            Some(a)
        }
    }
}

fn fetch_with_user_agent(
    url: &str,
    user_agent: &str,
) -> Result<(String, Option<String>, Option<String>), String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(SUBSCRIPTION_TIMEOUT)
        .user_agent(user_agent)
        .https_only(true)
        .build()
        .map_err(|_| "Не удалось подготовить загрузку подписки".to_owned())?;
    let response = client.get(url).send().map_err(|e| {
        if e.is_timeout() {
            "Сервер подписки не ответил за 20 секунд".to_owned()
        } else if e.is_redirect() {
            "Подписка перенаправлена на адрес без https или слишком много раз".to_owned()
        } else if e.is_builder() {
            "Некорректная ссылка подписки".to_owned()
        } else {
            "Не удалось загрузить подписку".to_owned()
        }
    })?;
    if !response.status().is_success() {
        return Err(format!(
            "Сервер подписки ответил с кодом {}",
            response.status().as_u16()
        ));
    }
    let title = response
        .headers()
        .get("profile-title")
        .and_then(|value| std::str::from_utf8(value.as_bytes()).ok())
        .and_then(profile_title);
    let routing = response
        .headers()
        .get("routing")
        .and_then(|value| std::str::from_utf8(value.as_bytes()).ok())
        .map(str::to_owned);
    let bytes = read_limited(response, MAX_SUBSCRIPTION_BYTES)?;
    let text = String::from_utf8(bytes).map_err(|_| "Подписка не в кодировке UTF-8".to_owned())?;
    Ok((text, title, routing))
}

/// The `profile-title` header is plain text, or `base64:<text>` when the name is not ASCII.
fn profile_title(header: &str) -> Option<String> {
    let header = header.trim();
    match header.strip_prefix("base64:") {
        None => Some(header.to_owned()),
        Some(encoded) => [STANDARD_PAD_INDIFFERENT, URL_SAFE_PAD_INDIFFERENT]
            .iter()
            .find_map(|engine| String::from_utf8(engine.decode(encoded.trim()).ok()?).ok()),
    }
}

fn read_limited(reader: impl Read, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Не удалось прочитать подписку".to_owned())?;
    if bytes.len() as u64 > limit {
        return Err("Подписка больше 1 МиБ".to_owned());
    }
    Ok(bytes)
}

/// Stored in `subscriptions.json` next to the imported profiles. The URL and the links are secrets.
#[derive(Clone, Serialize, Deserialize)]
struct StoredSubscription {
    id: String,
    url: String,
    title: String,
    updated_at: u64,
    items: Vec<StoredItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    routing: Option<RoutingBlock>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredItem {
    id: String,
    name: String,
    link: String,
}

fn subscriptions_path() -> Result<PathBuf, String> {
    Ok(crate::imported_path()?.with_file_name("subscriptions.json"))
}

fn lock_subscriptions() -> Result<MutexGuard<'static, ()>, String> {
    SUBSCRIPTION_LOCK
        .lock()
        .map_err(|_| "Не удалось заблокировать список подписок".to_owned())
}

fn read_subscriptions(path: &Path) -> Result<Vec<StoredSubscription>, String> {
    match std::fs::read(path) {
        Ok(data) => {
            serde_json::from_slice(&data).map_err(|_| "Список подписок повреждён".to_owned())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

fn write_subscriptions(path: &Path, subs: &[StoredSubscription]) -> Result<(), String> {
    let dir = path.parent().ok_or("Некорректный путь к подпискам")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    crate::compat::restrict_file(file.as_file()).map_err(|e| e.to_string())?;
    serde_json::to_writer(&mut file, subs).map_err(|e| e.to_string())?;
    file.as_file().sync_all().map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

/// Snapshot of the main list, taken under its own lock. Never called while holding SUBSCRIPTION_LOCK.
fn imported_snapshot(path: &Path) -> Result<Vec<crate::ImportedProfile>, String> {
    let _guard = crate::IMPORT_LOCK
        .lock()
        .map_err(|_| "Не удалось заблокировать список импортированных конфигураций")?;
    crate::read_imported(path)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Only an `https://` URL with a host is a subscription. Errors never repeat the URL.
fn checked_url(url: &str) -> Result<&str, String> {
    let token = match subscription_url(url) {
        Some(token) => token,
        None if url.trim().starts_with("http://") => {
            return Err("Поддерживаются только подписки по https://".to_owned())
        }
        None => return Err("Некорректная ссылка подписки".to_owned()),
    };
    if url::Url::parse(token).is_ok_and(|u| u.host_str().is_some()) {
        Ok(token)
    } else {
        Err("Некорректная ссылка подписки".to_owned())
    }
}

/// The display title: the header when it is a valid name, otherwise the subscription host.
fn resolve_title(header: Option<String>, url: &str) -> String {
    header
        .and_then(|title| crate::valid_import_name(&title).ok())
        .or_else(|| {
            let host = url::Url::parse(url).ok()?.host_str()?.to_owned();
            crate::valid_import_name(&host).ok()
        })
        .unwrap_or_else(|| "Подписка".to_owned())
}

/// Keeps the links the app can connect with, in subscription order and without duplicates. A link that is
/// already in `previous` keeps its id. Fails when nothing is left, so a bad download never empties a subscription.
fn parse_items(body: &str, previous: &[StoredItem]) -> Result<Vec<StoredItem>, String> {
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for raw in crate::extract_share_links(body) {
        let link = crate::normalise_share_link(raw);
        if crate::profile::vless_config(&link, 10808).is_err() || !seen.insert(link.clone()) {
            continue;
        }
        let Ok(parsed) = url::Url::parse(&link) else {
            continue;
        };
        let name = crate::valid_import_name(&crate::fragment_name(&parsed))
            .or_else(|_| crate::valid_import_name(parsed.host_str().unwrap_or_default()))
            .unwrap_or_else(|_| "Импорт".to_owned());
        let id = match previous.iter().find(|old| old.link == link) {
            Some(old) => old.id.clone(),
            None => crate::new_server_id()?,
        };
        items.push(StoredItem { id, name, link });
    }
    if items.is_empty() {
        return Err(NO_CONFIGS.to_owned());
    }
    Ok(items)
}

/// Applies a fetched body to `subs[index]`, or appends a new entry when `index` is None. Returns the entry's
/// position. Nothing is changed when the body has no usable links.
fn store_fetch(
    subs: &mut Vec<StoredSubscription>,
    index: Option<usize>,
    url: &str,
    body: &str,
    header: Option<String>,
    routing: Option<RoutingBlock>,
) -> Result<usize, String> {
    let previous = index.map(|i| subs[i].items.clone()).unwrap_or_default();
    let items = parse_items(body, &previous)?;
    let title = resolve_title(header, url);
    let updated_at = now_secs();
    let routing = routing.and_then(|block| block.validated().ok());
    match index {
        Some(i) => {
            let sub = &mut subs[i];
            sub.items = items;
            sub.title = title;
            sub.updated_at = updated_at;
            sub.routing = routing;
            Ok(i)
        }
        None => {
            subs.push(StoredSubscription {
                id: crate::new_server_id()?,
                url: url.to_owned(),
                title,
                updated_at,
                items,
                routing,
            });
            Ok(subs.len() - 1)
        }
    }
}

fn item_summary(item: &StoredItem, imported: &[crate::ImportedProfile]) -> serde_json::Value {
    let details = crate::link_details(&item.link);
    serde_json::json!({
        "id": item.id,
        "name": item.name,
        "host": details["host"],
        "port": details["port"],
        "transport": details["transport"],
        "security": details["security"],
        "added": imported.iter().any(|p| p.share_link == item.link),
    })
}

/// Summary for the UI: never contains the URL or any link.
fn subscription_summary(
    sub: &StoredSubscription,
    imported: &[crate::ImportedProfile],
) -> serde_json::Value {
    let items: Vec<serde_json::Value> = sub
        .items
        .iter()
        .map(|item| item_summary(item, imported))
        .collect();
    serde_json::json!({
        "id": sub.id,
        "title": sub.title,
        "updated_at": sub.updated_at,
        "items": items,
    })
}

/// Adds a subscription from its https URL, or refreshes it when the URL is already stored.
/// Returns its summary. Needs the network; no lock is held during the download.
pub fn add_subscription(url: &str) -> Result<serde_json::Value, String> {
    add_subscription_at(
        &subscriptions_path()?,
        &crate::imported_path()?,
        url,
        fetch_subscription_with_title,
    )
}

fn add_subscription_at(
    path: &Path,
    imported: &Path,
    url: &str,
    fetch: impl FnOnce(&str) -> Result<(String, Option<String>, Option<RoutingBlock>), String>,
) -> Result<serde_json::Value, String> {
    let url = checked_url(url)?;
    let (body, header, routing) = fetch(url)?;
    let sub = {
        let _guard = lock_subscriptions()?;
        let mut subs = read_subscriptions(path)?;
        let index = subs.iter().position(|s| s.url == url);
        let at = store_fetch(&mut subs, index, url, &body, header, routing)?;
        write_subscriptions(path, &subs)?;
        subs[at].clone()
    };
    Ok(subscription_summary(&sub, &imported_snapshot(imported)?))
}

/// Downloads a stored subscription again and returns its summary. A subscription deleted meanwhile is not
/// recreated.
pub fn refresh_subscription(id: &str) -> Result<serde_json::Value, String> {
    refresh_subscription_at(
        &subscriptions_path()?,
        &crate::imported_path()?,
        id,
        fetch_subscription_with_title,
    )
}

fn refresh_subscription_at(
    path: &Path,
    imported: &Path,
    id: &str,
    fetch: impl FnOnce(&str) -> Result<(String, Option<String>, Option<RoutingBlock>), String>,
) -> Result<serde_json::Value, String> {
    if !crate::valid_server_id(id) {
        return Err(BAD_ID.to_owned());
    }
    let url = {
        let _guard = lock_subscriptions()?;
        read_subscriptions(path)?
            .into_iter()
            .find(|s| s.id == id)
            .map(|s| s.url)
            .ok_or(NOT_FOUND)?
    };
    let (body, header, routing) = fetch(&url)?;
    let sub = {
        let _guard = lock_subscriptions()?;
        let mut subs = read_subscriptions(path)?;
        let index = subs.iter().position(|s| s.id == id).ok_or(NOT_FOUND)?;
        let at = store_fetch(&mut subs, Some(index), &url, &body, header, routing)?;
        write_subscriptions(path, &subs)?;
        subs[at].clone()
    };
    Ok(subscription_summary(&sub, &imported_snapshot(imported)?))
}

/// The group name shown for a subscription: its title cut to the group-name limit.
fn group_name(title: &str) -> String {
    let truncated: String = title
        .trim()
        .chars()
        .take(crate::groups::MAX_NAME_CHARS)
        .collect();
    let name = truncated.trim();
    if name.is_empty() {
        "Подписка".to_owned()
    } else {
        name.to_owned()
    }
}

/// Imports the subscription's links, makes its group contain exactly those profiles, then deletes
/// imported profiles that were in the old group but are no longer in the subscription.
fn sync_subscription_group(
    imported: &Path,
    groups_path: &Path,
    sub: &StoredSubscription,
) -> Result<(), String> {
    let old_members = crate::groups::list_at(groups_path)?
        .into_iter()
        .find(|g| g.id == sub.id)
        .map(|g| g.members)
        .unwrap_or_default();
    let items: Vec<(String, String)> = sub
        .items
        .iter()
        .map(|item| (item.link.clone(), item.name.clone()))
        .collect();
    let ids = crate::import_subscription_links_at(imported, &items)?;
    let members: Vec<String> = ids.iter().map(|id| format!("imported:{id}")).collect();
    crate::groups::upsert_at(groups_path, &sub.id, &group_name(&sub.title), &members)?;
    let current: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let stale: Vec<String> = old_members
        .iter()
        .filter_map(|member| member.strip_prefix("imported:"))
        .filter(|id| !current.contains(*id))
        .map(str::to_owned)
        .collect();
    crate::delete_imported_profiles_at(imported, &stale)
}

/// Adds a subscription from its https URL (or refreshes the one with the same URL), importing all
/// its configs into one group under the subscription's id. Returns its summary.
pub fn add_subscription_group(url: &str) -> Result<serde_json::Value, String> {
    add_subscription_group_at(
        &subscriptions_path()?,
        &crate::imported_path()?,
        &crate::groups::groups_path()?,
        url,
        fetch_subscription_with_title,
    )
}

fn add_subscription_group_at(
    path: &Path,
    imported: &Path,
    groups_path: &Path,
    url: &str,
    fetch: impl FnOnce(&str) -> Result<(String, Option<String>, Option<RoutingBlock>), String>,
) -> Result<serde_json::Value, String> {
    let url = checked_url(url)?;
    let (body, header, routing) = fetch(url)?;
    let sub = {
        let _guard = lock_subscriptions()?;
        let mut subs = read_subscriptions(path)?;
        let index = subs.iter().position(|s| s.url == url);
        let at = store_fetch(&mut subs, index, url, &body, header, routing)?;
        write_subscriptions(path, &subs)?;
        subs[at].clone()
    };
    sync_subscription_group(imported, groups_path, &sub)?;
    Ok(subscription_summary(&sub, &imported_snapshot(imported)?))
}

/// Downloads a stored subscription again, updates its imported profiles and group, and returns its
/// summary. A subscription deleted meanwhile is not recreated.
pub fn refresh_subscription_group(id: &str) -> Result<serde_json::Value, String> {
    refresh_subscription_group_at(
        &subscriptions_path()?,
        &crate::imported_path()?,
        &crate::groups::groups_path()?,
        id,
        fetch_subscription_with_title,
    )
}

fn refresh_subscription_group_at(
    path: &Path,
    imported: &Path,
    groups_path: &Path,
    id: &str,
    fetch: impl FnOnce(&str) -> Result<(String, Option<String>, Option<RoutingBlock>), String>,
) -> Result<serde_json::Value, String> {
    if !crate::valid_server_id(id) {
        return Err(BAD_ID.to_owned());
    }
    let url = {
        let _guard = lock_subscriptions()?;
        read_subscriptions(path)?
            .into_iter()
            .find(|s| s.id == id)
            .map(|s| s.url)
            .ok_or(NOT_FOUND)?
    };
    let (body, header, routing) = fetch(&url)?;
    let sub = {
        let _guard = lock_subscriptions()?;
        let mut subs = read_subscriptions(path)?;
        let index = subs.iter().position(|s| s.id == id).ok_or(NOT_FOUND)?;
        let at = store_fetch(&mut subs, Some(index), &url, &body, header, routing)?;
        write_subscriptions(path, &subs)?;
        subs[at].clone()
    };
    sync_subscription_group(imported, groups_path, &sub)?;
    Ok(subscription_summary(&sub, &imported_snapshot(imported)?))
}

/// Removes a subscription together with its group and the imported profiles that were in that group.
pub fn delete_subscription_group(id: &str) -> Result<(), String> {
    delete_subscription_group_at(
        &subscriptions_path()?,
        &crate::imported_path()?,
        &crate::groups::groups_path()?,
        id,
    )
}

fn delete_subscription_group_at(
    path: &Path,
    imported: &Path,
    groups_path: &Path,
    id: &str,
) -> Result<(), String> {
    if !crate::valid_server_id(id) {
        return Err(BAD_ID.to_owned());
    }
    let removed_sub = {
        let _guard = lock_subscriptions()?;
        let mut subs = read_subscriptions(path)?;
        match subs.iter().position(|s| s.id == id) {
            Some(index) => {
                subs.remove(index);
                write_subscriptions(path, &subs)?;
                true
            }
            None => false,
        }
    };
    let removed_group = crate::groups::remove_at(groups_path, id)?;
    if !removed_sub && removed_group.is_none() {
        return Err(NOT_FOUND.to_owned());
    }
    let ids: Vec<String> = removed_group
        .map(|group| {
            group
                .members
                .into_iter()
                .filter_map(|member| member.strip_prefix("imported:").map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    crate::delete_imported_profiles_at(imported, &ids)
}

/// Lists the stored subscriptions. `added` tells whether the main list already has the item.
pub fn list_subscriptions() -> Result<Vec<serde_json::Value>, String> {
    list_subscriptions_at(&subscriptions_path()?, &crate::imported_path()?)
}

fn list_subscriptions_at(path: &Path, imported: &Path) -> Result<Vec<serde_json::Value>, String> {
    let subs = {
        let _guard = lock_subscriptions()?;
        read_subscriptions(path)?
    };
    let imported = imported_snapshot(imported)?;
    Ok(subs
        .iter()
        .map(|sub| subscription_summary(sub, &imported))
        .collect())
}

/// The stored routing block of a subscription, or `None` when it uses the client's base routing.
pub fn subscription_routing(id: &str) -> Result<Option<RoutingBlock>, String> {
    if !crate::valid_server_id(id) {
        return Err(BAD_ID.to_owned());
    }
    let _guard = lock_subscriptions()?;
    let subs = read_subscriptions(&subscriptions_path()?)?;
    Ok(subs
        .into_iter()
        .find(|s| s.id == id)
        .ok_or(NOT_FOUND)?
        .routing)
}

/// Save (or clear, with `None`) the routing block a subscription overrides the base routing with.
pub fn set_subscription_routing(id: &str, routing: Option<RoutingBlock>) -> Result<(), String> {
    if !crate::valid_server_id(id) {
        return Err(BAD_ID.to_owned());
    }
    let routing = match routing {
        Some(block) => Some(block.validated()?),
        None => None,
    };
    let path = subscriptions_path()?;
    let _guard = lock_subscriptions()?;
    let mut subs = read_subscriptions(&path)?;
    let sub = subs.iter_mut().find(|s| s.id == id).ok_or(NOT_FOUND)?;
    sub.routing = routing;
    write_subscriptions(&path, &subs)
}

/// The routing override for an imported profile: the block of the subscription group that contains it.
pub fn routing_for_profile(profile_id: &str) -> Result<Option<RoutingBlock>, String> {
    routing_for_profile_at(
        profile_id,
        &subscriptions_path()?,
        &crate::groups::groups_path()?,
    )
}

fn routing_for_profile_at(
    profile_id: &str,
    subs_path: &Path,
    groups_path: &Path,
) -> Result<Option<RoutingBlock>, String> {
    if !crate::valid_server_id(profile_id) {
        return Err("Некорректный идентификатор конфигурации".to_owned());
    }
    let member = format!("imported:{profile_id}");
    let group_id = crate::groups::list_at(groups_path)?
        .into_iter()
        .find(|group| group.members.iter().any(|m| m == &member))
        .map(|group| group.id);
    let Some(group_id) = group_id else {
        return Ok(None);
    };
    let _guard = lock_subscriptions()?;
    let subs = read_subscriptions(subs_path)?;
    let block = subs
        .into_iter()
        .find(|s| s.id == group_id)
        .and_then(|s| s.routing);
    Ok(match block {
        Some(block) => Some(block.validated()?),
        None => None,
    })
}

/// Removes a subscription. The main list is never touched.
pub fn delete_subscription(id: &str) -> Result<(), String> {
    delete_subscription_at(&subscriptions_path()?, id)
}

fn delete_subscription_at(path: &Path, id: &str) -> Result<(), String> {
    if !crate::valid_server_id(id) {
        return Err(BAD_ID.to_owned());
    }
    let _guard = lock_subscriptions()?;
    let mut subs = read_subscriptions(path)?;
    let index = subs.iter().position(|s| s.id == id).ok_or(NOT_FOUND)?;
    subs.remove(index);
    write_subscriptions(path, &subs)
}

/// Adds one item of a subscription to the main list, as an ordinary import named after the item. Needs no
/// network. Returns the main-list entry; an item already in the main list is refused by the import.
pub fn add_subscription_item(sub_id: &str, item_id: &str) -> Result<serde_json::Value, String> {
    add_subscription_item_at(
        &subscriptions_path()?,
        &crate::imported_path()?,
        sub_id,
        item_id,
    )
}

fn add_subscription_item_at(
    path: &Path,
    imported: &Path,
    sub_id: &str,
    item_id: &str,
) -> Result<serde_json::Value, String> {
    if !crate::valid_server_id(sub_id) || !crate::valid_server_id(item_id) {
        return Err(BAD_ID.to_owned());
    }
    let (link, name) = {
        let _guard = lock_subscriptions()?;
        let subs = read_subscriptions(path)?;
        let sub = subs.iter().find(|s| s.id == sub_id).ok_or(NOT_FOUND)?;
        let item = sub
            .items
            .iter()
            .find(|i| i.id == item_id)
            .ok_or("Конфигурация не найдена")?;
        (item.link.clone(), item.name.clone())
    };
    crate::import_profiles_at(imported, &link, Some(&name))?
        .into_iter()
        .next()
        .ok_or_else(|| "Не удалось импортировать конфигурацию".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read_imported;
    use base64::{
        engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
        Engine,
    };
    use std::{fs, os::unix::fs::PermissionsExt};

    const XHTTP_LINK: &str = "vless://11111111-2222-3333-4444-555555555555@a.example.com:8443?type=xhttp&security=tls&fp=safari&sni=a.example.com&alpn=h2&encryption=none&allowInsecure=0&insecure=0&mode=stream-one&path=%2Fx#Two";

    #[test]
    fn decode_returns_plain_text_with_links_unchanged() {
        let body = "vless://a@a.example.com:443?x=1#One\nhysteria2://b@b.example.com:443#Two\n";
        assert_eq!(decode_subscription(body).unwrap(), body);
    }

    #[test]
    fn decode_accepts_standard_base64_with_line_breaks() {
        let text = format!("{XHTTP_LINK}\nvless://a@a.example.com:443?type=tcp&security=tls#One");
        let encoded = STANDARD.encode(&text);
        let wrapped = format!("{}\r\n{}\n", &encoded[..10], &encoded[10..]);
        assert_eq!(decode_subscription(&wrapped).unwrap(), text);
    }

    #[test]
    fn decode_accepts_url_safe_base64_without_padding() {
        // The text must produce '-' or '_' so that only the URL-safe alphabet can decode it.
        let text = format!("{XHTTP_LINK}\n>>>>>>>>>>>>");
        let encoded = URL_SAFE_NO_PAD.encode(&text);
        assert!(!encoded.ends_with('='));
        assert!(encoded.contains(['-', '_']));
        assert_eq!(decode_subscription(&encoded).unwrap(), text);
    }

    #[test]
    fn decode_rejects_garbage_and_base64_without_links() {
        assert!(decode_subscription("").is_err());
        assert!(decode_subscription("!!! not a subscription !!!").is_err());
        assert!(decode_subscription(&STANDARD.encode("hello world")).is_err());
    }

    #[test]
    fn subscription_url_requires_one_https_token() {
        assert_eq!(
            subscription_url("  https://sub.example.com/abc?token=t \n"),
            Some("https://sub.example.com/abc?token=t")
        );
        assert_eq!(subscription_url("http://sub.example.com/abc"), None);
        assert_eq!(subscription_url("https://sub.example.com/a b"), None);
        assert_eq!(
            subscription_url(&format!("https://sub.example.com/a\n{XHTTP_LINK}")),
            None
        );
        assert_eq!(subscription_url(XHTTP_LINK), None);
        assert_eq!(subscription_url(""), None);
    }

    #[test]
    fn body_is_limited_to_one_mib() {
        let limit = MAX_SUBSCRIPTION_BYTES as usize;
        let exact = vec![b'a'; limit];
        assert_eq!(
            read_limited(&exact[..], MAX_SUBSCRIPTION_BYTES)
                .unwrap()
                .len(),
            limit
        );
        let over = vec![b'a'; limit + 1];
        assert!(read_limited(&over[..], MAX_SUBSCRIPTION_BYTES).is_err());
    }

    #[test]
    fn fetch_refuses_plain_http_without_leaking_the_url() {
        // https_only rejects the scheme before any connection is attempted.
        let err = fetch_subscription("http://127.0.0.1:9/secret-token").unwrap_err();
        assert!(!err.contains("secret-token"));
        assert!(!err.contains("127.0.0.1"));
    }

    const TCP_LINK: &str = "vless://11111111-2222-3333-4444-555555555555@a.example.com:443?type=tcp&security=tls&flow=xtls-rprx-vision&fp=edge&sni=a.example.com&alpn=h2&encryption=none&allowInsecure=0&insecure=0&mode=stream-one&path=%2F#One";
    const HY2_LINK: &str = "hy2://secret@c.example.com:443/?sni=c.example.com#Three";
    const NEW_LINK: &str = "vless://11111111-2222-3333-4444-555555555557@e.example.com:443?type=tcp&security=tls&flow=xtls-rprx-vision&fp=edge&sni=e.example.com&alpn=h2&encryption=none&allowInsecure=0&insecure=0&mode=stream-one&path=%2F#New";
    const BAD_LINK: &str = "vless://not-a-uuid@d.example.com:443?type=tcp&security=tls#Bad";
    const SUB_URL: &str = "https://sub.example.com/TOKEN-SECRET/path?token=abc";

    /// A fake download: the body is already decoded, as fetch_subscription returns it.
    fn fake(
        body: &str,
        title: Option<&str>,
    ) -> impl FnOnce(&str) -> Result<(String, Option<String>, Option<RoutingBlock>), String> {
        let (body, title) = (body.to_owned(), title.map(str::to_owned));
        move |_: &str| Ok((body, title, None))
    }

    fn stores(dir: &tempfile::TempDir) -> (std::path::PathBuf, std::path::PathBuf) {
        (
            dir.path().join("subscriptions.json"),
            dir.path().join("imported-profiles.json"),
        )
    }

    #[test]
    fn add_keeps_only_accepted_links_and_summaries_hide_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let body = [
            TCP_LINK,
            XHTTP_LINK,
            HY2_LINK,
            BAD_LINK,
            TCP_LINK,
            "vpn://abc",
        ]
        .join("\n");
        let summary = add_subscription_at(&subs, &imported, SUB_URL, fake(&body, None)).unwrap();
        assert_eq!(summary["title"], "sub.example.com");
        let mut top: Vec<&str> = summary
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        top.sort_unstable();
        assert_eq!(top, ["id", "items", "title", "updated_at"]);
        let items = summary["items"].as_array().unwrap();
        let names: Vec<&str> = items.iter().map(|i| i["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["One", "Two", "Three"]);
        assert_eq!(items[1]["port"], 8443);
        assert_eq!(items[2]["transport"], "hysteria2");
        let mut keys: Vec<&str> = items[0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "added",
                "host",
                "id",
                "name",
                "port",
                "security",
                "transport"
            ]
        );
        assert_eq!(items[0]["added"], false);
        let text = summary.to_string();
        assert!(
            !text.contains("TOKEN-SECRET") && !text.contains("token=") && !text.contains("://")
        );
        assert_eq!(
            list_subscriptions_at(&subs, &imported).unwrap(),
            vec![summary]
        );
        assert_eq!(
            fs::metadata(&subs).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let stored = fs::read_to_string(&subs).unwrap();
        assert!(stored.contains(SUB_URL));
        assert!(stored.contains("hysteria2://secret@c.example.com"));
        assert!(!stored.contains("not-a-uuid") && !stored.contains("vpn://"));
    }

    #[test]
    fn same_url_refreshes_one_entry_and_keeps_ids_of_unchanged_links() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let first = add_subscription_at(
            &subs,
            &imported,
            SUB_URL,
            fake(&[TCP_LINK, XHTTP_LINK].join("\n"), Some("First")),
        )
        .unwrap();
        let second = add_subscription_at(
            &subs,
            &imported,
            SUB_URL,
            fake(&[XHTTP_LINK, NEW_LINK].join("\n"), Some("Second")),
        )
        .unwrap();
        let list = list_subscriptions_at(&subs, &imported).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0], second);
        assert_eq!(second["id"], first["id"]);
        assert_eq!(second["title"], "Second");
        let (old, new) = (&first["items"], &second["items"]);
        assert_eq!(new.as_array().unwrap().len(), 2);
        assert_eq!(new[0]["id"], old[1]["id"]);
        assert_eq!(new[0]["name"], "Two");
        assert_ne!(new[1]["id"], old[0]["id"]);
        assert_ne!(new[1]["id"], old[1]["id"]);
        assert_eq!(new[1]["name"], "New");
    }

    #[test]
    fn unusable_bodies_store_nothing_and_leave_the_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        assert!(
            add_subscription_at(&subs, &imported, SUB_URL, fake("vpn://abc\nhello", None)).is_err()
        );
        assert!(!subs.exists());
        let first = add_subscription_at(&subs, &imported, SUB_URL, fake(TCP_LINK, None)).unwrap();
        let before = fs::read(&subs).unwrap();
        let id = first["id"].as_str().unwrap();
        assert!(refresh_subscription_at(&subs, &imported, id, fake(BAD_LINK, None)).is_err());
        assert!(refresh_subscription_at(&subs, &imported, id, fake("", None)).is_err());
        assert_eq!(fs::read(&subs).unwrap(), before);
        fs::write(&subs, b"{broken").unwrap();
        assert!(list_subscriptions_at(&subs, &imported)
            .unwrap_err()
            .contains("повреждён"));
    }

    #[test]
    fn title_comes_from_the_header_or_falls_back_to_the_host() {
        assert_eq!(profile_title(" Plain ").as_deref(), Some("Plain"));
        assert_eq!(
            profile_title("Моя подписка").as_deref(),
            Some("Моя подписка")
        );
        let encoded = format!("base64:{}", STANDARD.encode("Моя подписка"));
        assert_eq!(profile_title(&encoded).as_deref(), Some("Моя подписка"));
        assert_eq!(profile_title("base64:!!!"), None);
        assert_eq!(resolve_title(Some("  Name  ".into()), SUB_URL), "Name");
        assert_eq!(
            resolve_title(Some("x".repeat(129)), SUB_URL),
            "sub.example.com"
        );
        assert_eq!(resolve_title(None, SUB_URL), "sub.example.com");
    }

    #[test]
    fn an_item_joins_the_main_list_once_without_touching_the_subscription() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let sub = add_subscription_at(
            &subs,
            &imported,
            SUB_URL,
            fake(&[TCP_LINK, XHTTP_LINK].join("\n"), None),
        )
        .unwrap();
        let sub_id = sub["id"].as_str().unwrap().to_owned();
        let item_id = sub["items"][0]["id"].as_str().unwrap().to_owned();
        let subs_before = fs::read(&subs).unwrap();
        let added = add_subscription_item_at(&subs, &imported, &sub_id, &item_id).unwrap();
        assert_eq!(added["name"], "One");
        assert_eq!(added["host"], "a.example.com");
        assert_eq!(fs::read(&subs).unwrap(), subs_before);
        let main = read_imported(&imported).unwrap();
        assert_eq!(main.len(), 1);
        assert_eq!(main[0].share_link, TCP_LINK);
        let list = list_subscriptions_at(&subs, &imported).unwrap();
        assert_eq!(list[0]["items"][0]["added"], true);
        assert_eq!(list[0]["items"][1]["added"], false);
        let main_before = fs::read(&imported).unwrap();
        assert!(
            add_subscription_item_at(&subs, &imported, &sub_id, &item_id)
                .unwrap_err()
                .contains("уже")
        );
        assert_eq!(fs::read(&imported).unwrap(), main_before);
        let unknown = "0".repeat(32);
        assert!(
            add_subscription_item_at(&subs, &imported, &sub_id, &unknown)
                .unwrap_err()
                .contains("не найдена")
        );
    }

    #[test]
    fn refresh_and_delete_never_touch_the_main_list() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let sub = add_subscription_at(
            &subs,
            &imported,
            SUB_URL,
            fake(&[TCP_LINK, XHTTP_LINK].join("\n"), None),
        )
        .unwrap();
        let sub_id = sub["id"].as_str().unwrap().to_owned();
        let item_id = sub["items"][0]["id"].as_str().unwrap().to_owned();
        add_subscription_item_at(&subs, &imported, &sub_id, &item_id).unwrap();
        let main_before = fs::read(&imported).unwrap();
        let refreshed =
            refresh_subscription_at(&subs, &imported, &sub_id, fake(XHTTP_LINK, None)).unwrap();
        assert_eq!(refreshed["items"].as_array().unwrap().len(), 1);
        assert_eq!(fs::read(&imported).unwrap(), main_before);
        delete_subscription_at(&subs, &sub_id).unwrap();
        assert!(list_subscriptions_at(&subs, &imported).unwrap().is_empty());
        assert_eq!(fs::read(&imported).unwrap(), main_before);
    }

    #[test]
    fn a_subscription_deleted_during_refresh_is_not_resurrected() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let sub = add_subscription_at(&subs, &imported, SUB_URL, fake(TCP_LINK, None)).unwrap();
        let sub_id = sub["id"].as_str().unwrap().to_owned();
        // The fetch runs with no lock held, so it can delete the subscription itself without deadlocking.
        let result = refresh_subscription_at(&subs, &imported, &sub_id, |_: &str| {
            delete_subscription_at(&subs, &sub_id).unwrap();
            Ok((XHTTP_LINK.to_owned(), None, None))
        });
        assert!(result.unwrap_err().contains("не найдена"));
        assert!(list_subscriptions_at(&subs, &imported).unwrap().is_empty());
    }

    #[test]
    fn plain_http_and_malformed_ids_are_refused_before_any_fetch() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let err = add_subscription_at(
            &subs,
            &imported,
            "http://sub.example.com/TOKEN",
            |_: &str| -> Result<(String, Option<String>, Option<RoutingBlock>), String> {
                panic!("fetched a plain http subscription")
            },
        )
        .unwrap_err();
        assert!(err.contains("https") && !err.contains("TOKEN"));
        assert!(!subs.exists());
        assert!(
            refresh_subscription_at(&subs, &imported, "../../x", fake(TCP_LINK, None)).is_err()
        );
        assert!(delete_subscription_at(&subs, "X").is_err());
        assert!(add_subscription_item_at(&subs, &imported, "ab", "cd").is_err());
    }

    fn group_store(dir: &tempfile::TempDir) -> std::path::PathBuf {
        dir.path().join("profile-groups.json")
    }

    fn member_key(id: &str) -> String {
        format!("imported:{id}")
    }

    #[test]
    fn add_subscription_group_imports_all_links_into_one_named_group() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let groups = group_store(&dir);
        let body = [TCP_LINK, XHTTP_LINK, BAD_LINK].join("\n");
        let summary = add_subscription_group_at(
            &subs,
            &imported,
            &groups,
            SUB_URL,
            fake(&body, Some("Моя подписка")),
        )
        .unwrap();
        let sub_id = summary["id"].as_str().unwrap();
        let profiles = read_imported(&imported).unwrap();
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].share_link, TCP_LINK);
        assert_eq!(profiles[1].share_link, XHTTP_LINK);
        let stored = crate::groups::list_at(&groups).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].id.as_str(), sub_id);
        assert_eq!(stored[0].name, summary["title"].as_str().unwrap());
        assert_eq!(stored[0].name, "Моя подписка");
        assert_eq!(
            stored[0].members,
            profiles
                .iter()
                .map(|p| member_key(&p.id))
                .collect::<Vec<_>>()
        );
        let items = summary["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| item["added"] == true));
        let listed = list_subscriptions_at(&subs, &imported).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["id"].as_str(), Some(sub_id));
    }

    #[test]
    fn reimporting_the_same_url_replaces_one_group_and_drops_disappeared_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let groups = group_store(&dir);
        let first = add_subscription_group_at(
            &subs,
            &imported,
            &groups,
            SUB_URL,
            fake(&[TCP_LINK, XHTTP_LINK].join("\n"), Some("First")),
        )
        .unwrap();
        let sub_id = first["id"].as_str().unwrap().to_owned();
        let before = read_imported(&imported).unwrap();
        let tcp_id = before[0].id.clone();
        let xhttp_id = before[1].id.clone();
        let second = add_subscription_group_at(
            &subs,
            &imported,
            &groups,
            SUB_URL,
            fake(&[XHTTP_LINK, NEW_LINK].join("\n"), Some("Second")),
        )
        .unwrap();
        assert_eq!(second["id"].as_str(), Some(sub_id.as_str()));
        assert_eq!(list_subscriptions_at(&subs, &imported).unwrap().len(), 1);
        let stored = crate::groups::list_at(&groups).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].id, sub_id);
        assert_eq!(stored[0].name, "Second");
        let profiles = read_imported(&imported).unwrap();
        assert_eq!(profiles.len(), 2);
        assert!(profiles.iter().all(|p| p.id != tcp_id));
        let xhttp = profiles
            .iter()
            .find(|p| p.share_link == XHTTP_LINK)
            .unwrap();
        assert_eq!(xhttp.id, xhttp_id, "an unchanged link keeps its profile");
        let expected: Vec<String> = profiles.iter().map(|p| member_key(&p.id)).collect();
        assert_eq!(stored[0].members, expected);
        assert!(!stored[0].members.contains(&member_key(&tcp_id)));
    }

    #[test]
    fn failed_group_refresh_leaves_group_and_profiles_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let groups = group_store(&dir);
        let summary =
            add_subscription_group_at(&subs, &imported, &groups, SUB_URL, fake(TCP_LINK, None))
                .unwrap();
        let id = summary["id"].as_str().unwrap().to_owned();
        let groups_before = fs::read(&groups).unwrap();
        let imported_before = fs::read(&imported).unwrap();
        let subs_before = fs::read(&subs).unwrap();
        for body in [format!("{BAD_LINK}\nhello"), String::new()] {
            let err =
                refresh_subscription_group_at(&subs, &imported, &groups, &id, fake(&body, None))
                    .unwrap_err();
            assert!(err.contains("конфигураций"), "{err}");
            assert_eq!(fs::read(&groups).unwrap(), groups_before);
            assert_eq!(fs::read(&imported).unwrap(), imported_before);
            assert_eq!(fs::read(&subs).unwrap(), subs_before);
        }
    }

    #[test]
    fn refresh_subscription_group_replaces_members_and_deletes_disappeared_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let groups = group_store(&dir);
        let summary = add_subscription_group_at(
            &subs,
            &imported,
            &groups,
            SUB_URL,
            fake(&[TCP_LINK, XHTTP_LINK].join("\n"), Some("First")),
        )
        .unwrap();
        let id = summary["id"].as_str().unwrap().to_owned();
        let before = read_imported(&imported).unwrap();
        let tcp_id = before[0].id.clone();
        let refreshed = refresh_subscription_group_at(
            &subs,
            &imported,
            &groups,
            &id,
            fake(&[XHTTP_LINK, NEW_LINK].join("\n"), Some("Second")),
        )
        .unwrap();
        assert_eq!(refreshed["id"].as_str(), Some(id.as_str()));
        assert_eq!(refreshed["title"], "Second");
        let profiles = read_imported(&imported).unwrap();
        assert_eq!(profiles.len(), 2);
        assert!(profiles.iter().all(|p| p.id != tcp_id));
        let stored = crate::groups::list_at(&groups).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].id, id);
        assert_eq!(stored[0].name, "Second");
        assert_eq!(
            stored[0].members,
            profiles
                .iter()
                .map(|p| member_key(&p.id))
                .collect::<Vec<_>>()
        );
        let listed = list_subscriptions_at(&subs, &imported).unwrap();
        assert_eq!(
            listed[0]["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|i| i["added"] == true),
            true
        );
    }

    #[test]
    fn deleting_a_subscription_group_removes_only_its_own_profiles_and_group() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let groups = group_store(&dir);
        let summary = add_subscription_group_at(
            &subs,
            &imported,
            &groups,
            SUB_URL,
            fake(&[TCP_LINK, XHTTP_LINK].join("\n"), Some("Подписка")),
        )
        .unwrap();
        let sub_id = summary["id"].as_str().unwrap().to_owned();
        // A profile and a group created outside the subscription must survive.
        let other_group = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        crate::import_profiles_at(&imported, HY2_LINK, None).unwrap();
        let other_profile = read_imported(&imported)
            .unwrap()
            .into_iter()
            .find(|p| p.share_link.starts_with("hysteria2://"))
            .unwrap();
        crate::groups::upsert_at(
            &groups,
            other_group,
            "Другая",
            &[member_key(&other_profile.id)],
        )
        .unwrap();
        delete_subscription_group_at(&subs, &imported, &groups, &sub_id).unwrap();
        assert!(list_subscriptions_at(&subs, &imported).unwrap().is_empty());
        let remaining_groups = crate::groups::list_at(&groups).unwrap();
        assert_eq!(remaining_groups.len(), 1);
        assert_eq!(remaining_groups[0].id, other_group);
        assert_eq!(
            remaining_groups[0].members,
            vec![member_key(&other_profile.id)]
        );
        let remaining_profiles = read_imported(&imported).unwrap();
        assert_eq!(remaining_profiles.len(), 1);
        assert_eq!(remaining_profiles[0].id, other_profile.id);
        // Deleting again reports not found and touches nothing.
        assert!(
            delete_subscription_group_at(&subs, &imported, &groups, &sub_id)
                .unwrap_err()
                .contains("не найдена")
        );
        assert_eq!(crate::groups::list_at(&groups).unwrap().len(), 1);
        assert_eq!(read_imported(&imported).unwrap().len(), 1);
    }

    #[test]
    fn deleting_imported_profiles_and_group_members_cleans_up_membership() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let groups = group_store(&dir);
        let summary = add_subscription_group_at(
            &subs,
            &imported,
            &groups,
            SUB_URL,
            fake(&[TCP_LINK, XHTTP_LINK].join("\n"), None),
        )
        .unwrap();
        let sub_id = summary["id"].as_str().unwrap().to_owned();
        let profiles = read_imported(&imported).unwrap();
        let (first, second) = (profiles[0].id.clone(), profiles[1].id.clone());
        // delete_imported_profile path: the profile goes and its member key is dropped.
        crate::delete_imported_profiles_at(
            &imported,
            &[first.clone(), "ffffffffffffffffffffffffffffffff".to_owned()],
        )
        .unwrap();
        crate::groups::remove_member_at(&groups, &member_key(&first)).unwrap();
        let stored = crate::groups::list_at(&groups).unwrap();
        assert_eq!(stored[0].id, sub_id);
        assert_eq!(stored[0].members, vec![member_key(&second)]);
        let remaining = read_imported(&imported).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, second);
    }

    #[test]
    fn group_name_is_bounded_and_has_a_fallback() {
        assert_eq!(group_name(&"я".repeat(45)).chars().count(), 40);
        assert_eq!(group_name("  Моя подписка  "), "Моя подписка");
        assert_eq!(group_name("   "), "Подписка");
    }
    #[test]
    fn extracts_routing_block_from_json_body_and_happ_header() {
        let body = r#"[{"dns":{"servers":[{"address":"https://77.88.8.8/dns-query","domains":["domain:ru","domain:vk.com"]},{"address":"https://8.8.8.8/dns-query"}]},"routing":{"domainStrategy":"IPIfNonMatch","rules":[{"type":"field","domain":["domain:ru","domain:vk.com"],"outboundTag":"direct"},{"type":"field","ip":["geoip:private","geoip:ru"],"outboundTag":"direct"},{"type":"field","network":"tcp,udp","outboundTag":"proxy"}]}}]"#;
        let block = parse_routing_json(body).unwrap();
        assert_eq!(block.address, "https://77.88.8.8/dns-query");
        assert_eq!(block.domains, vec!["domain:ru", "domain:vk.com"]);
        assert_eq!(block.ips, vec!["geoip:private", "geoip:ru"]);
        assert_eq!(block.domain_strategy, "IPIfNonMatch");
        let header = format!(
            "happ://routing/onadd/{}",
            URL_SAFE_NO_PAD.encode(r#"{"DirectIp":["geoip:private","geoip:ru"],"DirectSites":["domain:ru"],"DomainStrategy":"IPIfNonMatch"}"#)
        );
        let from_header = parse_happ_routing(&header).unwrap();
        assert_eq!(from_header.domains, vec!["domain:ru"]);
        assert_eq!(from_header.ips, vec!["geoip:private", "geoip:ru"]);
        assert_eq!(from_header.domain_strategy, "IPIfNonMatch");
        assert!(parse_routing_json("[]").is_none());
        assert!(parse_happ_routing("https://evil.example").is_none());
    }

    #[test]
    fn subscription_routing_can_be_viewed_edited_and_found_by_profile() {
        let dir = tempfile::tempdir().unwrap();
        let (subs, imported) = stores(&dir);
        let groups = group_store(&dir);
        let block = RoutingBlock {
            address: "https://77.88.8.8/dns-query".into(),
            domains: vec!["domain:ru".into()],
            ips: vec!["geoip:ru".into()],
            domain_strategy: "IPIfNonMatch".into(),
        };
        let fetched = block.clone();
        let summary =
            add_subscription_group_at(&subs, &imported, &groups, SUB_URL, move |_: &str| {
                Ok((TCP_LINK.to_owned(), None, Some(fetched.clone())))
            })
            .unwrap();
        let sub_id = summary["id"].as_str().unwrap().to_owned();
        let profile = read_imported(&imported).unwrap().remove(0);
        // Stored block is returned as-is for the UI.
        let _guard = lock_subscriptions().unwrap();
        let stored = read_subscriptions(&subs).unwrap().remove(0);
        drop(_guard);
        assert_eq!(stored.routing.as_ref(), Some(&block));
        // Routing lookup resolves the subscription group that contains the profile.
        crate::groups::upsert_at(&groups, &sub_id, "Sub", &[member_key(&profile.id)]).unwrap();
        // Use temporary paths without touching the real user paths.
        let found = routing_for_profile_at(&profile.id, &subs, &groups).unwrap();
        assert_eq!(found, Some(block.clone()));
        assert_eq!(
            routing_for_profile_at(&"f".repeat(32), &subs, &groups).unwrap(),
            None
        );
    }
}
