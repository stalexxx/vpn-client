use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex, OnceLock},
    time::Duration,
};

#[derive(Default)]
pub struct State {
    pub selected: Mutex<Option<String>>,
    pub operation: Mutex<()>,
}
fn socket_path() -> Result<std::path::PathBuf, String> {
    let path = if cfg!(debug_assertions) {
        std::env::var_os("VPN_CLIENT_DEV_SOCKET")
            .or_else(|| std::env::var_os("VPN_CLIENT_TEST_SOCKET"))
            .map(std::path::PathBuf::from)
            .unwrap_or(vpn_core::mcp_control_socket_path()?)
    } else {
        vpn_core::mcp_control_socket_path()?
    };
    Ok(path)
}

struct Server {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

fn server() -> &'static Mutex<Option<Server>> {
    static SERVER: OnceLock<Mutex<Option<Server>>> = OnceLock::new();
    SERVER.get_or_init(|| Mutex::new(None))
}

pub fn active() -> bool {
    server().lock().map(|slot| slot.as_ref().is_some_and(|s| !s.thread.is_finished())).unwrap_or(false)
}

fn settings_path() -> Result<std::path::PathBuf, String> {
    Ok(vpn_core::compat::data_dir()?.join("mcp-enabled"))
}

pub fn enabled() -> Result<bool, String> {
    match fs::read_to_string(settings_path()?) {
        Ok(value) => match value.trim() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err("Некорректная настройка MCP".into()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.to_string()),
    }
}

pub fn start(state: Arc<State>) -> Result<(), String> {
    let mut slot = server().lock().map_err(|_| "Управление MCP недоступно")?;
    if slot.as_ref().is_some_and(|s| s.thread.is_finished()) { *slot = None; }
    if slot.is_none() {
        *slot = Some(start_at(state, &socket_path()?)?);
    }
    Ok(())
}

pub fn set_enabled(state: Arc<State>, enabled: bool) -> Result<(), String> {
    let path = settings_path()?;
    fs::create_dir_all(path.parent().ok_or("Некорректный путь настроек")?).map_err(|e| e.to_string())?;
    if enabled { start(state)?; }
    fs::write(path, if enabled { "true" } else { "false" }).map_err(|e| e.to_string())?;
    if !enabled { shutdown()?; }
    Ok(())
}

/// Stop the local MCP control socket server and remove its socket file.
pub fn shutdown() -> Result<(), String> {
    let mut slot = server().lock().map_err(|_| "Управление MCP недоступно")?;
    if let Some(server) = slot.take() {
        server.stop.store(true, Ordering::Release);
        server.thread.join().map_err(|_| "Не удалось остановить MCP")?;
    }
    Ok(())
}

fn start_at(state: Arc<State>, path: &std::path::Path) -> Result<Server, String> {
    let dir = path.parent().ok_or("Некорректный путь MCP")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let meta = fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
    if !meta.file_type().is_dir() || meta.uid() != unsafe { libc::geteuid() } {
        return Err("Каталог MCP должен принадлежать текущему пользователю".into());
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if !meta.file_type().is_socket() || meta.uid() != unsafe { libc::geteuid() } {
            return Err("Путь MCP занят посторонним файлом".into());
        }
        if UnixStream::connect(path).is_ok() {
            return Err("Приложение VPN уже запущено".into());
        }
        fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    let listener = UnixListener::bind(path).map_err(|e| e.to_string())?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    let path = path.to_owned();
    let thread = std::thread::spawn(move || {
        while !stopped.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let state = state.clone();
                    std::thread::spawn(move || handle(stream, state));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(50)),
                Err(_) => break,
            }
        }
        let _ = fs::remove_file(path);
    });
    Ok(Server { stop, thread })
}
fn handle(mut stream: UnixStream, state: Arc<State>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    let result = BufReader::new(&mut stream)
        .take(4096)
        .read_line(&mut line)
        .map_err(|_| "Не удалось прочитать запрос".to_owned())
        .and_then(|_| {
            let req: serde_json::Value =
                serde_json::from_str(&line).map_err(|_| "Некорректный запрос".to_owned())?;
            let _guard = state
                .operation
                .lock()
                .map_err(|_| "Управление VPN недоступно")?;
            match req["action"].as_str() {
                Some("connect") => {
                    let id = state.selected.lock().map_err(|_| "Выбор недоступен")?
                        .clone().ok_or("Выберите конфигурацию в приложении")?;
                    vpn_core::vpn_control::connect_imported_inner(&Default::default(), &id)
                }
                Some("disconnect") => vpn_core::vpn_control::stop_vpn_inner(&Default::default())
                    .map(|_| "VPN отключён.".to_owned()),
                Some("stats") => vpn_core::helper::stats().map(|v| v.to_string()),
                Some("log") => vpn_core::helper::log_tail(
                    req["lines"].as_u64().unwrap_or(50),
                    req["filter"].as_str(),
                ),
                Some("set_log_level") => match req["level"].as_str() {
                    Some(level @ ("info" | "warning")) => vpn_core::helper::set_log_level(level),
                    _ => Err("Допустимые уровни: info, warning".into()),
                },
                _ => Err("Неизвестная команда".into()),
            }
        });
    let response = match result {
        Ok(message) => serde_json::json!({"ok":true,"message":message}),
        Err(message) => serde_json::json!({"ok":false,"message":message}),
    };
    let _ = writeln!(stream, "{response}");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn socket_is_private_and_rejects_second_listener() {
        let dir = std::env::temp_dir().join(format!("vpn-nsh-control-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("control.sock");
        let server = start_at(Arc::new(State::default()), &path).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(
            matches!(start_at(Arc::new(State::default()), &path), Err(error) if error.contains("уже запущено"))
        );
        let mut stream = UnixStream::connect(&path).unwrap();
        writeln!(stream, "{{\"action\":\"unknown\"}}").unwrap();
        let mut response = String::new();
        BufReader::new(stream).read_line(&mut response).unwrap();
        let response: serde_json::Value = serde_json::from_str(&response).unwrap();
        assert_eq!(response["ok"], false);
        assert_eq!(response["message"], "Неизвестная команда");
        server.stop.store(true, Ordering::Release);
        server.thread.join().unwrap();
        assert!(!path.exists());
        let restarted = start_at(Arc::new(State::default()), &path).unwrap();
        restarted.stop.store(true, Ordering::Release);
        restarted.thread.join().unwrap();
        fs::remove_dir(&dir).unwrap();
    }
}
