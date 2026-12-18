//! Opening a link outside the app: the system browser, or whichever app handles it.

/// Opens `url` outside the app. Never blocks, and a failure is logged, not raised.
///
/// The webview's navigation handler calls this, and on Android that handler runs inside wry's
/// `shouldOverride` JNI callback: an `extern "C"` function, where a panic aborts the process.
/// The `webbrowser` crate panicked there (its jni 0.22 found a pending exception it could not
/// read, `Expected an exception after ExceptionCheck`), so any navigation off the app's origin
/// killed the app. Android therefore starts the intent itself, from a thread of its own.
pub(crate) fn open(url: &str) {
    #[cfg(target_os = "android")]
    android::open(url.to_owned());

    #[cfg(not(target_os = "android"))]
    if let Err(err) = webbrowser::open(url) {
        tracing::error!("Failed to open URL {url}: {err}");
    }
}

#[cfg(target_os = "android")]
mod android {
    use jni::{
        JNIEnv,
        objects::{JObject, JValue},
    };

    /// `Intent.FLAG_ACTIVITY_NEW_TASK`: needed when the context is the Application, harmless
    /// when it is an Activity.
    const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;

    /// Starts an `ACTION_VIEW` intent for `url` on a new thread: never inside a JNI callback,
    /// and a panic there ends that thread, not the app.
    pub(super) fn open(url: String) {
        let spawned = std::thread::Builder::new()
            .name("dioxus-open-url".into())
            .spawn(move || {
                let opened = manganis::android::with_activity(|env, context| {
                    let result = start_view_intent(env, context, &url);
                    // Whatever failed, no Java exception may stay pending on this thread.
                    if env.exception_check().unwrap_or(false) {
                        let _ = env.exception_describe();
                        let _ = env.exception_clear();
                    }
                    Some(result)
                });
                match opened {
                    Some(Ok(())) => {}
                    Some(Err(err)) => tracing::error!("Failed to open URL {url}: {err}"),
                    None => tracing::error!("Failed to open URL {url}: no Android context"),
                }
            });
        if let Err(err) = spawned {
            tracing::error!("Failed to open a URL: {err}");
        }
    }

    fn start_view_intent(
        env: &mut JNIEnv<'_>,
        context: &JObject<'_>,
        url: &str,
    ) -> jni::errors::Result<()> {
        let url = env.new_string(url)?;
        let uri = env
            .call_static_method(
                "android/net/Uri",
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                &[JValue::Object(&url)],
            )?
            .l()?;
        let action = env
            .get_static_field(
                "android/content/Intent",
                "ACTION_VIEW",
                "Ljava/lang/String;",
            )?
            .l()?;
        let intent = env.new_object(
            "android/content/Intent",
            "(Ljava/lang/String;Landroid/net/Uri;)V",
            &[JValue::Object(&action), JValue::Object(&uri)],
        )?;
        env.call_method(
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)],
        )?;
        env.call_method(
            context,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[JValue::Object(&intent)],
        )?;
        Ok(())
    }
}
