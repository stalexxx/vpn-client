use serde_json::{json, Value};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    time::Duration,
};

fn control(action: &str) -> Result<String, String> {
    let path = vpn_core::mcp_control_socket_path()?;
    control_at(&path, action)
}
fn control_at(path: &std::path::Path, action: &str) -> Result<String, String> {
    control_request_at(path, &json!({"action":action}))
}
fn control_request_at(path: &std::path::Path, request: &Value) -> Result<String, String> {
    let mut stream = UnixStream::connect(path).map_err(|_| {
        "Приложение VPN недоступно. Запустите его и выберите конфигурацию.".to_owned()
    })?;
    stream
        .set_read_timeout(Some(Duration::from_secs(120)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    writeln!(stream, "{request}")
        .map_err(|_| "Не удалось отправить команду приложению".to_owned())?;
    let mut line = String::new();
    BufReader::new(stream)
        .take(64 * 1024)
        .read_line(&mut line)
        .map_err(|_| "Не удалось получить ответ приложения".to_owned())?;
    let response: Value =
        serde_json::from_str(&line).map_err(|_| "Некорректный ответ приложения".to_owned())?;
    let message = response
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Нет ответа от приложения")
        .to_owned();
    if response.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(message)
    } else {
        Err(message)
    }
}

fn human_rate(bytes: f64) -> String {
    if bytes >= 1048576.0 {
        format!("{:.1} МБ/с", bytes / 1048576.0)
    } else if bytes >= 1024.0 {
        format!("{:.0} КБ/с", bytes / 1024.0)
    } else {
        format!("{bytes:.0} Б/с")
    }
}
fn human_total(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1073741824.0 {
        format!("{:.2} ГБ", b / 1073741824.0)
    } else if b >= 1048576.0 {
        format!("{:.1} МБ", b / 1048576.0)
    } else {
        format!("{:.0} КБ", b / 1024.0)
    }
}
/// Two counter samples `secs` apart give the current speed; totals are since the tunnel started.
fn sample_stats(path: &std::path::Path, secs: u64) -> Result<String, String> {
    let read = || -> Result<Value, String> {
        serde_json::from_str(&control_request_at(path, &json!({"action":"stats"}))?)
            .map_err(|_| "Некорректный ответ статистики".to_owned())
    };
    let first = read()?;
    std::thread::sleep(Duration::from_secs(secs));
    let second = read()?;
    let dt =
        (second["ts_ms"].as_f64().unwrap_or(0.0) - first["ts_ms"].as_f64().unwrap_or(0.0)) / 1000.0;
    if dt <= 0.0 {
        return Err("Не удалось измерить скорость".into());
    }
    let num = |v: &Value, route: &str, dir: &str| v[route][dir].as_u64().unwrap_or(0);
    let line = |route: &str, label: &str| {
        let rate = |dir: &str| {
            num(&second, route, dir).saturating_sub(num(&first, route, dir)) as f64 / dt
        };
        format!(
            "{label}: ↓ {} ↑ {} (всего ↓ {} ↑ {})",
            human_rate(rate("down")),
            human_rate(rate("up")),
            human_total(num(&second, route, "down")),
            human_total(num(&second, route, "up"))
        )
    };
    Ok(format!(
        "{}\n{}",
        line("vpn", "Через VPN"),
        line("direct", "Напрямую")
    ))
}

fn reply<F: Fn(&str) -> Result<String, String>>(request: Value, call: F) -> Option<Value> {
    let id = request.get("id")?.clone();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let result = match method {
        "initialize" => {
            json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"vpn-client","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":[
            {"name":"vpn_connect","description":"Включить выбранную конфигурацию VPN.","inputSchema":{"type":"object","properties":{},"additionalProperties":false}},
            {"name":"vpn_disconnect","description":"Отключить VPN","inputSchema":{"type":"object","properties":{},"additionalProperties":false}},
            {"name":"vpn_get_stats","description":"Трафик и текущая скорость по маршрутам: direct (мимо VPN, например BitTorrent) и vpn (через туннель). Скорость измеряется за интервал interval_secs.","inputSchema":{"type":"object","properties":{"interval_secs":{"type":"integer","minimum":1,"maximum":10,"default":2}},"additionalProperties":false}},
            {"name":"vpn_get_log","description":"Показать последние строки журнала Xray (маршрутизация direct / vpn-out видна при уровне info); можно отфильтровать по подстроке, например bittorrent.","inputSchema":{"type":"object","properties":{"lines":{"type":"integer","minimum":1,"maximum":300,"default":50},"filter":{"type":"string","maxLength":64}},"additionalProperties":false}},
            {"name":"vpn_set_log_level","description":"Уровень журнала Xray: info (с адресами назначения, только для диагностики) или warning. Применяется при следующем подключении.","inputSchema":{"type":"object","properties":{"level":{"type":"string","enum":["info","warning"]}},"required":["level"],"additionalProperties":false}},
        ]}),
        "tools/call" => {
            let args = request
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let name = request
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let response = match name {
                "vpn_connect" | "vpn_disconnect" => {
                    if args.as_object().is_some_and(|a| a.is_empty()) {
                        call(if name == "vpn_connect" {
                            "connect"
                        } else {
                            "disconnect"
                        })
                    } else {
                        Err("Параметры не поддерживаются".into())
                    }
                }
                "vpn_get_stats" => {
                    let secs = args
                        .get("interval_secs")
                        .and_then(Value::as_u64)
                        .unwrap_or(2);
                    if !args
                        .as_object()
                        .is_some_and(|o| o.keys().all(|k| k == "interval_secs"))
                        || !(1..=10).contains(&secs)
                    {
                        Err("Некорректный интервал".into())
                    } else {
                        vpn_core::mcp_control_socket_path()
                            .and_then(|path| sample_stats(&path, secs))
                    }
                }
                "vpn_get_log" => {
                    let lines = args.get("lines").and_then(Value::as_u64).unwrap_or(50);
                    let filter = args.get("filter").and_then(Value::as_str);
                    if !args
                        .as_object()
                        .is_some_and(|o| o.keys().all(|k| k == "lines" || k == "filter"))
                        || !(1..=300).contains(&lines)
                        || filter.is_some_and(|f| f.len() > 64)
                    {
                        Err("Некорректные параметры журнала".into())
                    } else {
                        vpn_core::mcp_control_socket_path().and_then(|path| {
                            control_request_at(
                                &path,
                                &json!({"action":"log","lines":lines,"filter":filter}),
                            )
                        })
                    }
                }
                "vpn_set_log_level" => match (
                    args.as_object().map(|o| o.len()),
                    args.get("level").and_then(Value::as_str),
                ) {
                    (Some(1), Some(level @ ("info" | "warning"))) => {
                        vpn_core::mcp_control_socket_path().and_then(|path| {
                            control_request_at(
                                &path,
                                &json!({"action":"set_log_level","level":level}),
                            )
                        })
                    }
                    _ => Err("Укажите level: info или warning".into()),
                },
                _ => Err("Неизвестная команда".into()),
            };
            match response {
                Ok(message) => json!({"content":[{"type":"text","text":message}]}),
                Err(message) => json!({"isError":true,"content":[{"type":"text","text":message}]}),
            }
        }
        _ => {
            return Some(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}}),
            )
        }
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn main() {
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let response = match serde_json::from_str(&line) {
            Ok(request) => reply(request, control),
            Err(_) => Some(
                json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            ),
        };
        if let Some(response) = response {
            if writeln!(stdout, "{response}")
                .and_then(|_| stdout.flush())
                .is_err()
            {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exposes_only_vpn_controls() {
        let list = reply(json!({"id":1,"method":"tools/list"}), |_| panic!()).unwrap();
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 5);
        assert_eq!(tools[0]["name"], "vpn_connect");
        assert_eq!(tools[1]["name"], "vpn_disconnect");
        assert_eq!(tools[2]["name"], "vpn_get_stats");
        assert_eq!(tools[3]["name"], "vpn_get_log");
        assert_eq!(tools[4]["name"], "vpn_set_log_level");
        let bad=reply(json!({"id":9,"method":"tools/call","params":{"name":"vpn_set_log_level","arguments":{"level":"debug"}}}), |_| panic!()).unwrap();
        assert_eq!(bad["result"]["isError"], true);
        let bad=reply(json!({"id":9,"method":"tools/call","params":{"name":"vpn_get_log","arguments":{"lines":0}}}), |_| panic!()).unwrap();
        assert_eq!(bad["result"]["isError"], true);
        let result = reply(
            json!({"id":2,"method":"tools/call","params":{"name":"vpn_connect","arguments":{}}}),
            |action| {
                assert_eq!(action, "connect");
                Ok("connected".into())
            },
        )
        .unwrap();
        assert_eq!(result["result"]["content"][0]["text"], "connected");
        let failure = reply(
            json!({"id":3,"method":"tools/call","params":{"name":"vpn_disconnect"}}),
            |action| {
                assert_eq!(action, "disconnect");
                Err("error".into())
            },
        )
        .unwrap();
        assert_eq!(failure["result"]["isError"], true);
        let invalid=reply(json!({"id":4,"method":"tools/call","params":{"name":"vpn_connect","arguments":{"extra":1}}}), |_| panic!()).unwrap();
        assert_eq!(invalid["result"]["isError"], true);
    }
    #[test]
    fn stdio_tools_forward_to_local_application_socket() {
        use std::os::unix::net::UnixListener;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            for expected in ["connect", "disconnect"] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&mut stream).read_line(&mut line).unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(request["action"], expected);
                writeln!(stream, "{}", json!({"ok":true,"message":expected})).unwrap();
            }
        });
        for (name, expected) in [("vpn_connect", "connect"), ("vpn_disconnect", "disconnect")] {
            let response = reply(
                json!({"id":1,"method":"tools/call","params":{"name":name,"arguments":{}}}),
                |action| control_at(&path, action),
            )
            .unwrap();
            assert_eq!(response["result"]["content"][0]["text"], expected);
        }
        server.join().unwrap();
    }
}
