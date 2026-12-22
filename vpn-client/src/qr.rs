//! QR-code scanning on Android: the ZXing scanner activity bundled with the
//! app (its manifest declares `CaptureActivity`), started through NSH's
//! activity bridge so the decoded text comes back to Rust.

use nsh::jni::objects::{JObject, JString, JValue};

/// Scan a QR code with the camera: the decoded text, "" when the user
/// cancels, or an "Ошибка: …" message on failure (shown as-is by the UI).
pub async fn scan() -> String {
    let started = nsh::with_env(|env| {
        let intent = env.new_object("android/content/Intent", "()V", &[])?;
        let ctx = ndk_context::android_context();
        // SAFETY: NSH initializes ndk-context (the VM and a global reference to
        // the application Context) once per process, before any app Rust code
        // runs; the reference outlives the process.
        let context = unsafe { JObject::from_raw(ctx.context().cast()) };
        let package_name = env
            .call_method(&context, "getPackageName", "()Ljava/lang/String;", &[])?
            .l()?;
        let package: JString<'_> = package_name.into();
        let package: String = env.get_string(&package)?.into();
        let package = env.new_string(package)?;
        let class = env.new_string("com.journeyapps.barcodescanner.CaptureActivity")?;
        env.call_method(
            &intent,
            "setClassName",
            "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&package), JValue::Object(&class)],
        )?;
        let formats = env.new_string("QR_CODE")?;
        let formats_key = env.new_string("SCAN_FORMATS")?;
        env.call_method(
            &intent,
            "putExtra",
            "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&formats_key), JValue::Object(&formats)],
        )?;
        let prompt = env.new_string("Наведите камеру на QR-код")?;
        let prompt_key = env.new_string("PROMPT_MESSAGE")?;
        env.call_method(
            &intent,
            "putExtra",
            "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;",
            &[JValue::Object(&prompt_key), JValue::Object(&prompt)],
        )?;
        let beep_key = env.new_string("BEEP_ENABLED")?;
        env.call_method(
            &intent,
            "putExtra",
            "(Ljava/lang/String;Z)Landroid/content/Intent;",
            &[JValue::Object(&beep_key), JValue::Bool(0)],
        )?;
        let orientation_key = env.new_string("SCAN_ORIENTATION_LOCKED")?;
        env.call_method(
            &intent,
            "putExtra",
            "(Ljava/lang/String;Z)Landroid/content/Intent;",
            &[JValue::Object(&orientation_key), JValue::Bool(0)],
        )?;
        // The future borrows nothing (its sender lives in a static table),
        // but its opaque type captures the env lifetime, so hand it to a
        // spawned task inside the closure and await our own oneshot outside.
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let pending = nsh::activity::start_for_result(env, &intent);
        tokio::spawn(async move {
            let _ = sender.send(pending.await);
        });
        Ok(receiver)
    });
    let pending = match started {
        Ok(pending) => pending,
        Err(error) => return format!("Ошибка: {error}"),
    };
    let result = match pending.await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => return format!("Ошибка: {error}"),
        Err(_) => return format!("Ошибка: сканирование не завершилось"),
    };
    match result {
        r if r.code == nsh::activity::RESULT_OK => {
            let Some(data) = r.data else {
                return String::new();
            };
            // SAFETY: `data` is a global reference owned here for the call.
            let data = unsafe { JObject::from_raw(data.as_raw()) };
            nsh::with_env(|env| {
                let key = env.new_string("SCAN_RESULT")?;
                let text = env
                    .call_method(
                        &data,
                        "getStringExtra",
                        "(Ljava/lang/String;)Ljava/lang/String;",
                        &[JValue::Object(&key)],
                    )?
                    .l()?;
                if text.is_null() {
                    return Ok(String::new());
                }
                let text: JString<'_> = text.into();
                Ok(String::from(env.get_string(&text)?))
            })
            .unwrap_or_else(|error| format!("Ошибка: {error}"))
        }
        // RESULT_CANCELED (the user went back) and any other code: no text.
        _ => String::new(),
    }
}
