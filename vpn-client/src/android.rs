//! VPN control on Android: the tunnel runs in the Java services of `android/glue`, reached through
//! `io.vpn.client.Bridge`. The Xray config is the one the desktop helper builds, so routing and
//! exclusions behave the same; AmneziaWG gets its `.conf`.

use nsh::jni::objects::{JClass, JObject, JValue};
use nsh::jni::JNIEnv;
use std::time::{Duration, Instant};

const IDLE: i32 = 0;
const BUSY: i32 = 1;
const AWG: i32 = 3;

fn call<R>(
    work: impl FnOnce(&mut JNIEnv<'_>, &JClass<'_>, &JObject<'_>) -> nsh::jni::errors::Result<R>,
) -> Result<R, String> {
    nsh::with_env(|env| {
        let ctx = ndk_context::android_context();
        // SAFETY: NSH initializes ndk-context with a global reference to the application Context
        // before any app Rust code runs; it outlives the process.
        let context = unsafe { JObject::from_raw(ctx.context().cast()) };
        // FindClass on an attached native thread does not see app classes: ask the app's loader.
        let loader = env
            .call_method(&context, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?
            .l()?;
        let name = env.new_string("io.vpn.client.Bridge")?;
        let class = env
            .call_method(&loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[JValue::Object(&name)])?
            .l()?;
        work(env, &JClass::from(class), &context)
    })
    .map_err(|error| format!("Android: {error}"))
}

fn state() -> Result<i32, String> {
    call(|env, class, context| {
        env.call_static_method(class, "state", "(Landroid/content/Context;)I", &[JValue::Object(context)])?.i()
    })
}

/// The state once the service finished starting or stopping.
fn settled() -> Result<i32, String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let state = state()?;
        if state != BUSY {
            return Ok(state);
        }
        if Instant::now() > deadline {
            return Err("VPN-служба не ответила за 30 секунд".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub fn status() -> String {
    match state() {
        Ok(state) => {
            vpn_core::probe::set_tunnel_up(state != IDLE);
            match state {
                IDLE => "Отключено",
                BUSY => "Подождите…",
                _ => "Подключено",
            }
            .into()
        }
        Err(error) => format!("Статус недоступен: {error}"),
    }
}

/// The exit address of the tunnel, waiting for its health check.
pub fn exit_ip() -> String {
    let deadline = Instant::now() + Duration::from_secs(25);
    while Instant::now() < deadline {
        let ip = call(|env, class, context| {
            let ip = env
                .call_static_method(class, "exitIp", "(Landroid/content/Context;)Ljava/lang/String;", &[JValue::Object(context)])?
                .l()?;
            Ok(String::from(env.get_string(&ip.into())?))
        });
        match ip {
            Ok(ip) if !ip.is_empty() => return ip,
            Ok(_) if matches!(state(), Ok(state) if state != IDLE) => {}
            _ => break,
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    "Не удалось получить".into()
}

/// Shows the system's VPN consent screen if it was not given yet, and asks to allow the
/// notification with the "Disconnect" button (a refusal does not stop the connection).
async fn permissions() -> Result<(), String> {
    let pending = call(|env, class, context| {
        let intent = env
            .call_static_method(class, "prepare", "(Landroid/content/Context;)Landroid/content/Intent;", &[JValue::Object(context)])?
            .l()?;
        if intent.is_null() {
            return Ok(None);
        }
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let answer = nsh::activity::start_for_result(env, &intent);
        tokio::spawn(async move {
            let _ = sender.send(answer.await);
        });
        Ok(Some(receiver))
    })?;
    if let Some(pending) = pending {
        match pending.await {
            Ok(Ok(result)) if result.code == nsh::activity::RESULT_OK => {}
            Ok(Err(error)) => return Err(error.to_string()),
            _ => return Err("Разрешение на VPN не выдано".into()),
        }
    }
    let _ = nsh::permissions::request(&["android.permission.POST_NOTIFICATIONS"]).await;
    Ok(())
}

fn start(id: &str) -> Result<String, String> {
    let (link, relay, routing) = vpn_core::vpn_control::tunnel_inputs(id)?;
    let awg = link.starts_with(vpn_core::awglink::SCHEME);
    let config = if awg {
        vpn_core::awglink::link_to_conf(&link)?
    } else {
        vpn_core::profile::vless_tun_config_with_routing(
            &link,
            // Only validated here: the Java service replaces the inbound with Android's TUN.
            "vpntun0",
            relay.as_deref(),
            false,
            None,
            &vpn_core::read_bypass()?,
            routing.as_ref(),
        )?
        .to_string()
    };
    let started = call(|env, class, context| {
        let config = env.new_string(&config)?;
        env.call_static_method(
            class,
            "connect",
            "(Landroid/content/Context;Ljava/lang/String;Z)Z",
            &[JValue::Object(context), JValue::Object(&config), JValue::Bool(awg.into())],
        )?
        .z()
    })?;
    if !started {
        return Err("Дождитесь окончания предыдущей операции".into());
    }
    let state = settled()?;
    let switch_failed =
        call(|env, class, _| env.call_static_method(class, "switchFailed", "()Z", &[])?.z())?;
    if switch_failed {
        Err("не удалось переключить профиль".into())
    } else if state == IDLE || (state == AWG) != awg {
        Err("не удалось запустить туннель".into())
    } else {
        vpn_core::probe::set_tunnel_up(true);
        Ok("Подключено".into())
    }
}

pub async fn connect(profile: String) -> String {
    let result = async {
        let p: serde_json::Value = serde_json::from_str(&profile).map_err(|e| e.to_string())?;
        if p["kind"] != "imported" {
            return Err("Импортируйте конфигурацию или подписку".to_owned());
        }
        let id = p["id"].as_str().unwrap_or("").to_owned();
        permissions().await?;
        Ok(super::background(move || start(&id).unwrap_or_else(|e| format!("Ошибка: {e}"))).await)
    }
    .await;
    result.unwrap_or_else(|e| format!("Ошибка: {e}"))
}

pub fn disconnect() -> String {
    let result = call(|env, class, context| {
        env.call_static_method(class, "disconnect", "(Landroid/content/Context;)V", &[JValue::Object(context)])?.v()
    })
    .and_then(|()| settled());
    match result {
        Ok(IDLE) => {
            vpn_core::probe::set_tunnel_up(false);
            "Отключено".into()
        }
        Ok(_) => "Ошибка: не удалось отключить VPN".into(),
        Err(error) => format!("Ошибка: {error}"),
    }
}
