//! The page's side of [`host`](crate::host) functions: a `POST` to the host that loaded it.

use serde::{Serialize, de::DeserializeOwned};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::HostError;

/// Whether a host loaded this page: it writes `window.__g3host` before anything else runs.
pub fn has_host() -> bool {
    web_sys::window()
        .and_then(|window| js_sys::Reflect::get(&window, &"__g3host".into()).ok())
        .is_some_and(|host| host.is_object())
}

/// The host's operating system, which it writes into `window.__g3host.platform`.
pub fn host_platform() -> Option<String> {
    let window: JsValue = web_sys::window()?.into();
    let host = js_sys::Reflect::get(&window, &"__g3host".into()).ok()?;
    js_sys::Reflect::get(&host, &"platform".into())
        .ok()?
        .as_string()
}

/// `window.__g3host.app[key]`, decoded.
pub fn startup_value<T: DeserializeOwned>(key: &str) -> Option<T> {
    let window: JsValue = web_sys::window()?.into();
    let host = js_sys::Reflect::get(&window, &"__g3host".into()).ok()?;
    let app = js_sys::Reflect::get(&host, &"app".into()).ok()?;
    let value = js_sys::Reflect::get(&app, &key.into()).ok()?;
    if value.is_undefined() {
        return None;
    }
    let json = js_sys::JSON::stringify(&value).ok()?.as_string()?;
    serde_json::from_str(&json).ok()
}

/// Tell the host the page's first render is done, which keeps an over-the-air page it installed
/// (`pages` on the host). Once per page load; nothing in a plain browser.
pub fn report_ready() {
    if !has_host() {
        return;
    }
    let Some(window) = web_sys::window() else {
        return;
    };
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    let _ = window.fetch_with_str_and_init("/__g3/ready", &init);
}

/// Run the host function `name` with `args` (its arguments, as a tuple) and decode its answer.
pub async fn call<T: DeserializeOwned>(name: &str, args: &impl Serialize) -> Result<T, HostError> {
    if !has_host() {
        return Err(HostError::unavailable());
    }
    let window = web_sys::window().ok_or_else(|| HostError::new("This page has no window."))?;

    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    init.set_body(&JsValue::from_str(&serde_json::to_string(args)?));
    let headers = web_sys::Headers::new().map_err(js)?;
    headers
        .set("content-type", "application/json")
        .map_err(js)?;
    init.set_headers(&headers);

    let response: web_sys::Response =
        JsFuture::from(window.fetch_with_str_and_init(&format!("/__host/fn/{name}"), &init))
            .await
            .map_err(js)?
            .dyn_into()
            .map_err(js)?;
    let text = JsFuture::from(response.text().map_err(js)?)
        .await
        .map_err(js)?
        .as_string()
        .unwrap_or_default();
    if !response.ok() {
        return Err(HostError::new(match text.is_empty() {
            true => format!("The app's host answered {}.", response.status()),
            false => text,
        }));
    }
    serde_json::from_str::<Result<T, HostError>>(&text)?
}

fn js(error: JsValue) -> HostError {
    HostError::new(
        error
            .as_string()
            .unwrap_or_else(|| format!("The app's host could not be reached: {error:?}")),
    )
}
