//! The web build's files: an installed over-the-air page's (`pages`), or else the ones dx puts
//! in the bundle under `www/`.

/// The bytes of `<path>` in the page this launch serves, or `None` when it has no such file. An
/// installed page is served whole: a file it lacks is not taken from the bundle's.
pub(crate) fn read(path: &str) -> Option<Vec<u8>> {
    let path = path.trim_start_matches('/');
    if path.is_empty() || path.split(['/', '\\']).any(|part| part == "..") {
        return None;
    }
    match crate::pages::read(path) {
        Some(installed) => installed,
        None => read_bundled(path),
    }
}

#[cfg(target_os = "android")]
pub(crate) fn read_bundled(path: &str) -> Option<Vec<u8>> {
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

/// `www/` under the bundle's `assets/`, where dx puts it (beside the executable on Windows and
/// iOS, in `Resources` in a macOS app, under `lib/<app>` on Linux), or the directory
/// `DIOXUS_HOSTED_WWW` names (such as a web build's `public/`, for running a host by hand).
#[cfg(not(target_os = "android"))]
pub(crate) fn read_bundled(path: &str) -> Option<Vec<u8>> {
    let file = match std::env::var_os("DIOXUS_HOSTED_WWW") {
        Some(www) => std::path::PathBuf::from(www).join(path),
        None => dioxus_asset_resolver::asset_path(format!("/assets/www/{path}")).ok()?,
    };
    std::fs::read(file).ok()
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
