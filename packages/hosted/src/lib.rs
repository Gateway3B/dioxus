//! Hosted mode: the app's **web build** runs inside the platform's WebView, and this crate is the
//! native host beside it (design: `G3-WASM-WEBVIEW.md` at the repository root). The same app
//! runs hosted on Android, iOS, Windows, macOS and Linux.
//!
//! With the `host` feature, [`launch`] starts a server on `127.0.0.1` at a port fixed per app
//! (the page's storage is per origin, so it must not move between launches) and points the
//! WebView at it. The server:
//!
//! - serves the web build from `www/` in the app bundle (Android assets, or the bundle's
//!   `assets/` elsewhere);
//! - lets in only the WebView, which enters once with a per-launch secret;
//! - runs the app's [`host`] functions for its page;
//! - forwards everything else to the backend through the native request client, so the session
//!   stays in the same cookie jar the native build uses;
//! - mounts the app's own routes (`HostConfig::with_routes`) for what a page cannot do.
//!
//! The rest of this crate is in every build: [`host`] functions and [`HostError`] compile
//! everywhere, so an app calls them without asking which way it was built.

use std::fmt;

/// Mark an async function as one that runs natively: in the host of a hosted app, and directly
/// in a native build that is not hosted. A hosted page calls the host for it; a page in a plain
/// browser gets [`HostError::unavailable`].
///
/// ```rust,ignore
/// #[host]
/// pub async fn pick_folder() -> Result<Option<String>, HostError> {
///     let folder = rfd::AsyncFileDialog::new().pick_folder().await;
///     Ok(folder.map(|folder| folder.path().display().to_string()))
/// }
/// ```
///
/// Arguments and the `Ok` value cross as JSON: owned, `Serialize` and `DeserializeOwned`. The
/// body's future must be `Send`, since the host runs it on its own runtime; move blocking or
/// thread-bound work into `spawn_blocking`.
pub use dioxus_hosted_macro::host;

#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
mod dev;
#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
mod host;
#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
mod page_updates;
#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
pub mod pages;
#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
mod server;
#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
mod www;
#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
pub use axum;
#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
pub use host::*;

#[cfg(all(feature = "page", target_arch = "wasm32"))]
#[doc(hidden)]
pub mod page;

#[doc(hidden)]
pub mod __private {
    #[cfg(all(feature = "host", not(target_arch = "wasm32")))]
    pub use inventory;
    pub use serde_json;
}

/// Why a [`host`] function failed. Any `std::error::Error` converts into it with `?`; for a
/// message of your own, [`HostError::new`]. Like `anyhow::Error`, it is not an error type itself,
/// which is what lets every error convert into it.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct HostError(String);

impl HostError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The error a [`host`] function gives a page that has no host: a plain browser.
    pub fn unavailable() -> Self {
        Self("This needs the app; a browser cannot do it.".into())
    }

    pub fn message(&self) -> &str {
        &self.0
    }
}

impl<E: std::error::Error> From<E> for HostError {
    fn from(error: E) -> Self {
        Self(error.to_string())
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HostError({:?})", self.0)
    }
}

/// Whether this build has a host: a native build (its own host), or a hosted app's page loaded
/// by its host. False in a plain browser.
pub fn is_hosted() -> bool {
    #[cfg(all(target_arch = "wasm32", feature = "page"))]
    return page::has_host();
    #[cfg(all(target_arch = "wasm32", not(feature = "page")))]
    return false;
    #[cfg(not(target_arch = "wasm32"))]
    true
}

/// The operating system the app runs on, as `std::env::consts::OS` names it (`"android"`,
/// `"ios"`, `"windows"`, `"macos"`, `"linux"`): a native build's own, or a hosted page's
/// host's. `None` in a plain browser, where there is no app. For choosing what to offer (a
/// platform's sign-in, an install button's wording), not for markup a server renders.
pub fn platform() -> Option<String> {
    #[cfg(all(target_arch = "wasm32", feature = "page"))]
    return page::host_platform();
    #[cfg(all(target_arch = "wasm32", not(feature = "page")))]
    return None;
    #[cfg(not(target_arch = "wasm32"))]
    Some(std::env::consts::OS.to_string())
}

/// A value the host gave the page at boot with `HostConfig::with_startup_value` or
/// `with_startup_fn`, read synchronously from `window.__g3host.app[key]`: what a first render
/// needs before any [`host`] function could answer (a data folder, a mode). `None` when the page
/// has no host, the key is missing or it does not decode as `T`, and always in a native build,
/// which reads the same state directly.
pub fn startup_value<T: serde::de::DeserializeOwned>(key: &str) -> Option<T> {
    #[cfg(all(target_arch = "wasm32", feature = "page"))]
    return page::startup_value(key);
    #[cfg(not(all(target_arch = "wasm32", feature = "page")))]
    {
        let _ = key;
        None
    }
}

/// A registered [`host`] function: its name, and how the host runs it on JSON arguments.
#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
#[doc(hidden)]
pub struct HostFn {
    pub name: &'static str,
    pub call: fn(Vec<u8>) -> HostFnFuture,
}

#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
#[doc(hidden)]
pub type HostFnFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, String>> + Send>>;

#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
inventory::collect!(HostFn);

// The body of a `#[host]` function, chosen by how this crate was built rather than the app: the
// call to the host in a hosted page, the error in a plain browser, and the function's own body
// in every native build.

#[cfg(all(target_arch = "wasm32", feature = "page"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __host_fn_body {
    (($name:expr), ($($arg:ident),*), $body:block) => {
        $crate::page::call($name, &($($arg,)*)).await
    };
}

#[cfg(all(target_arch = "wasm32", not(feature = "page")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __host_fn_body {
    (($name:expr), ($($arg:ident),*), $body:block) => {{
        let _ = ($($arg,)*);
        ::core::result::Result::Err($crate::HostError::unavailable())
    }};
}

#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __host_fn_body {
    (($name:expr), ($($arg:ident),*), $body:block) => {
        $body
    };
}

// Registration: only a host mounts its functions.

#[cfg(all(feature = "host", not(target_arch = "wasm32")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __host_fn_register {
    (($name:expr), $function:ident, ($($arg:ident: $ty:ty),*)) => {
        $crate::__private::inventory::submit! {
            $crate::HostFn {
                name: $name,
                call: |body| ::std::boxed::Box::pin(async move {
                    let ($($arg,)*): ($($ty,)*) = $crate::__private::serde_json::from_slice(&body)
                        .map_err(|error| error.to_string())?;
                    let answer = $function($($arg),*).await;
                    $crate::__private::serde_json::to_vec(&answer)
                        .map_err(|error| error.to_string())
                }),
            }
        }
    };
}

#[cfg(not(all(feature = "host", not(target_arch = "wasm32"))))]
#[doc(hidden)]
#[macro_export]
macro_rules! __host_fn_register {
    (($name:expr), $function:ident, ($($arg:ident: $ty:ty),*)) => {};
}
