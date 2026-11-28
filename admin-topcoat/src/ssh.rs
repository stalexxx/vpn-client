//! One-shot SSH helpers ported from `src-tauri/src/install.rs` (`check_ssh`,
//! `add_ssh_key`) without tauri: no `InstallState`, no async runtime handle.
//! Callers run these inside `spawn_blocking` (see `app::blocking`).
//!
//! Validation messages and secret scrubbing match the Tauri originals exactly.

use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
};

/// Temporary SSH_ASKPASS helper: prints the password from the child's
/// environment, never stores it.
struct Askpass(PathBuf);

impl Askpass {
    fn create() -> Result<Self, String> {
        use std::os::unix::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!(
            "vpnclient-askpass-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir(&dir).map_err(|_| "Не удалось подготовить вход по паролю")?;
        let _ = std::fs::set_permissions(
            &dir,
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        );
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
/// a *changed* key still fails on every later connection. `key` is the chosen private key
/// name in ~/.ssh; it only applies to key authentication.
fn ssh_command(
    password: Option<&str>,
    askpass: Option<&Askpass>,
    port: Option<u16>,
    key: Option<&str>,
) -> Command {
    let mut ssh = Command::new("/usr/bin/ssh");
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
            // The key was validated before the call; a failure here would only
            // mean it vanished since.
            let _ = vpn_core::apply_ssh_key(&mut ssh, key);
            ssh.args(["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes"]);
        }
    }
    ssh
}

/// The key to authorize on the server (file name, public key line): the chosen
/// one, else the app-wide default key, else the first usable default pair.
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
    default_key_pair_in(&PathBuf::from(home).join(".ssh"))
}

/// First default key (app key, ed25519, rsa) that has both halves; a lone
/// `.pub` is skipped because it could not log in later.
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
/// Replaces a bare `Permission denied` with an actionable message; anything
/// else passes through unchanged.
pub(crate) fn auth_hint(error: String) -> String {
    if error.contains("Permission denied") {
        "Доступ запрещён: неверный пароль/ключ, либо сервер вообще не принимает вход по паролю. Проверьте пароль; если пароли запрещены — добавьте ключ вручную (ssh-copy-id root@хост) и повторите.".to_owned()
    } else {
        error
    }
}
 /// Verifies SSH login to `target` (password and/or key). Blocking: run inside
/// `spawn_blocking`.
pub fn check_ssh_blocking(
    target: &str,
    password: Option<&str>,
    ssh_key: Option<&str>,
) -> Result<String, String> {
    if !target.starts_with("root@") || !vpn_core::valid_ssh_target(target) {
        return Err("Укажите SSH-цель в формате root@хост или root@хост:порт".into());
    }
    let password = password.filter(|p| !p.is_empty());
    if password.as_deref().is_some_and(|p| !valid_password(p)) {
        return Err("Недопустимый SSH-пароль".into());
    }
    let ssh_key = ssh_key.filter(|k| !k.is_empty());
    if let Some(name) = ssh_key
        .as_ref()
        .filter(|n| **n != vpn_core::SYSTEM_SSH_KEY)
    {
        vpn_core::resolve_ssh_key(name)?;
    }
    let askpass = password.as_deref().map(|_| Askpass::create()).transpose()?;
    let (dest, port) = vpn_core::split_ssh_target(target);
    let output = ssh_command(password, askpass.as_ref(), port, ssh_key)
        .args(["--", dest, "printf 'VPNCLIENT_SSH_OK\\n'"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Не удалось запустить SSH: {e}"))?;
    if output.status.success() {
        return Ok("SSH-подключение успешно: вход на сервер выполнен.".into());
    }
    let mut error = strip_ansi(&String::from_utf8_lossy(&output.stderr));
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
    Err(auth_hint(error.trim().to_owned()))
}

/// Authorizes the configured public key using a one-time SSH password, then
/// verifies key login. Blocking: run inside `spawn_blocking`.
pub fn add_ssh_key_blocking(
    target: &str,
    password: &str,
    ssh_key: Option<&str>,
) -> Result<String, String> {
    if !target.starts_with("root@") || !vpn_core::valid_ssh_target(target) {
        return Err("Некорректная SSH-цель".into());
    }
    if !valid_password(password) {
        return Err(
            "Введите SSH-пароль (не более 256 символов, без переносов строк).".into(),
        );
    }
    let ssh_key = ssh_key.filter(|k| !k.is_empty());
    let (name, public_key) = if ssh_key.as_deref() == Some(vpn_core::SYSTEM_SSH_KEY) {
        let home = std::env::var_os("HOME").ok_or("Домашний каталог не найден")?;
        let dir = PathBuf::from(home).join(".ssh");
        ["id_ed25519", "id_rsa"]
            .iter()
            .find_map(|name| {
                vpn_core::ssh_public_key_line(name)
                    .ok()
                    .map(|key| ((*name).to_owned(), key))
            })
            .ok_or_else(|| {
                format!(
                    "Для системного SSH не найдена пара id_ed25519 или id_rsa в {}",
                    dir.display()
                )
            })?
    } else {
        key_to_install(ssh_key.as_deref()).ok_or(
            "Подходящая пара SSH-ключей не найдена в ~/.ssh. Создайте ключ или выберите существующий в настройках.",
        )?
    };
    let askpass = Askpass::create()?;
    let (dest, port) = vpn_core::split_ssh_target(target);
    let script = "umask 077; mkdir -p ~/.ssh; touch ~/.ssh/authorized_keys; IFS= read -r k; grep -qxF \"$k\" ~/.ssh/authorized_keys || printf '%s\\n' \"$k\" >> ~/.ssh/authorized_keys";
    let mut child = ssh_command(Some(password), Some(&askpass), port, None)
        .args(["--", dest, script])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Не удалось запустить SSH: {e}"))?;
    let write_result = child
        .stdin
        .take()
        .ok_or("Не удалось передать публичный ключ")?
        .write_all(format!("{public_key}\n").as_bytes());
    let output = child
        .wait_with_output()
        .map_err(|e| format!("Ошибка SSH: {e}"))?;
    if !output.status.success() || write_result.is_err() {
        let error = strip_ansi(&String::from_utf8_lossy(&output.stderr))
            .replace(password, "[скрыто]");
        return Err(auth_hint(if error.trim().is_empty() {
            "Не удалось добавить ключ на сервер.".into()
        } else {
            error.trim().to_owned()
        }));
    }
    let verify = ssh_command(None, None, port, ssh_key)
        .args(["--", dest, "true"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Ключ {name} добавлен, но не удалось проверить вход: {e}"))?;
    if !verify.status.success() {
        return Err(auth_hint(format!(
            "Ключ {name} добавлен, но вход по настройкам сервера не подтверждён: {}",
            strip_ansi(&String::from_utf8_lossy(&verify.stderr)).trim()
        )));
    }
    Ok(format!(
        "Ключ {name} добавлен. Вход по SSH-ключу успешно проверен."
    ))
}

/// Reads one line of piped remote output while scrubbing the SSH password.
/// (Kept for parity with the Tauri install reader; unused by one-shot calls.)
#[allow(dead_code)]
pub fn scrubbed_line(raw: &[u8], ssh_password: Option<&str>) -> String {
    let line = strip_ansi(&String::from_utf8_lossy(raw));
    let mut display = line;
    if let Some(secret) = ssh_password.filter(|s| !s.is_empty()) {
        display = display.replace(secret, "[скрыто]");
    }
    display
}

#[allow(dead_code)]
pub fn read_scrubbed<R: std::io::Read>(reader: R, ssh_password: Option<&str>) -> Vec<String> {
    BufReader::new(reader)
        .split(b'\n')
        .filter_map(|line| line.ok())
        .map(|bytes| scrubbed_line(&bytes, ssh_password))
        .collect()
}
