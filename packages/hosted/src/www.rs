//! The web build's files, which dx puts in the bundle under `www/`.

/// The bytes of `www/<path>`, or `None` when the bundle has no such file.
pub(crate) fn read(path: &str) -> Option<Vec<u8>> {
    let path = path.trim_start_matches('/');
    if path.is_empty() || path.split('/').any(|part| part == "..") {
        return None;
    }
    read_bundled(path)
}

#[cfg(target_os = "android")]
fn read_bundled(path: &str) -> Option<Vec<u8>> {
    use std::ptr::NonNull;

    let ctx = ndk_context::android_context();
    let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let manager = env
        .call_method(
            unsafe { jni::objects::JObject::from_raw(ctx.context().cast()) },
            "getAssets",
            "()Landroid/content/res/AssetManager;",
            &[],
        )
        .ok()?
        .l()
        .ok()?;

    unsafe {
        let manager = ndk_sys::AAssetManager_fromJava(env.get_native_interface(), *manager);
        let manager = ndk::asset::AssetManager::from_ptr(NonNull::new(manager)?);
        let name = std::ffi::CString::new(format!("www/{path}")).ok()?;
        let mut asset = manager.open(&name)?;
        Some(asset.buffer().ok()?.to_vec())
    }
}

/// `www/` beside the executable (on iOS, under the bundle's `assets/`, where dx puts it), or the
/// directory `DIOXUS_HOSTED_WWW` names (such as a web build's `public/`, for running the host on
/// a desktop).
#[cfg(not(target_os = "android"))]
fn read_bundled(path: &str) -> Option<Vec<u8>> {
    let root = match std::env::var_os("DIOXUS_HOSTED_WWW") {
        Some(www) => std::path::PathBuf::from(www),
        None => {
            let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
            match cfg!(target_os = "ios") {
                true => dir.join("assets").join("www"),
                false => dir.join("www"),
            }
        }
    };
    std::fs::read(root.join(path)).ok()
}

pub(crate) fn mime(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
