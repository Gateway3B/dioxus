//! The host: the server the WebView loads the page from, and its launch.

use std::net::TcpListener;
use std::sync::{Arc, OnceLock, RwLock};

use crate::server;

/// What [`launch`] needs: the app's id (which fixes the port), the backend, and the app's extras.
///
/// Most apps never make one: `dioxus::launch` starts the host itself in a host build, with the
/// app id dx builds in, the fullstack server URL as the backend, and the routes and startup
/// values libraries register ([`HostRoutes`], [`HostStartup`]). Pass one through
/// `LaunchBuilder::with_cfg` to add to them.
pub struct HostConfig {
    app_id: String,
    backend: String,
    startup: serde_json::Map<String, serde_json::Value>,
    startup_fns: Vec<(String, StartupFn)>,
    routes: Option<axum::Router>,
    desktop: dioxus_desktop::Config,
    page_updates: Option<crate::pages::PageUpdates>,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self::new(app_id())
    }
}

impl dioxus_vdom::LaunchConfig for HostConfig {}

/// The app's bundle identifier, which dx builds into a host (`DIOXUS_HOSTED_APP_ID`).
pub fn app_id() -> &'static str {
    option_env!("DIOXUS_HOSTED_APP_ID").unwrap_or("dev.dioxus.app")
}

/// Routes a library mounts on every host, such as a plugin bridge. Register with
/// `inventory::submit!(dioxus::hosted::HostRoutes(my_router))` (`dioxus::hosted::__private`
/// re-exports `inventory`).
pub struct HostRoutes(pub fn() -> axum::Router);

inventory::collect!(HostRoutes);

/// A value a library gives every page at load, under `window.__g3host.app[key]`.
pub struct HostStartup {
    pub key: &'static str,
    pub value: fn() -> serde_json::Value,
}

inventory::collect!(HostStartup);

impl HostConfig {
    /// `app_id` is the bundle identifier, such as `net.gateway3.tawny`.
    pub fn new(app_id: impl Into<String>) -> Self {
        Self {
            app_id: app_id.into(),
            backend: String::new(),
            startup: Default::default(),
            startup_fns: Vec::new(),
            routes: None,
            desktop: dioxus_desktop::Config::new(),
            page_updates: None,
        }
    }

    /// The server the page's API requests go to, such as `https://tawny.example` or a backend
    /// running on the device. Change it later with [`set_backend`].
    pub fn with_backend(mut self, url: impl Into<String>) -> Self {
        self.backend = url.into();
        self
    }

    /// A value the page reads synchronously at boot from `window.__g3host.app[key]`.
    pub fn with_startup_value(mut self, key: impl Into<String>, value: serde_json::Value) -> Self {
        self.startup.insert(key.into(), value);
        self
    }

    /// A value the page reads at boot from `window.__g3host.app[key]`, taken when the page is
    /// served rather than at launch: for state that can change while the host runs, such as the
    /// system's dark mode after the page reloads.
    pub fn with_startup_fn(
        mut self,
        key: impl Into<String>,
        value: impl Fn() -> serde_json::Value + Send + Sync + 'static,
    ) -> Self {
        self.startup_fns.push((key.into(), Arc::new(value)));
        self
    }

    /// The app's own host routes. Give them paths under `/__<app>/`; requests carry the WebView's
    /// session like every other, and other origins are refused before they reach these.
    pub fn with_routes(mut self, routes: axum::Router) -> Self {
        self.routes = Some(routes);
        self
    }

    /// Take newer pages over the air (see [`pages`](crate::pages)). The same as calling
    /// [`pages::configure`](crate::pages::configure) before launch.
    pub fn with_page_updates(mut self, updates: crate::pages::PageUpdates) -> Self {
        self.page_updates = Some(updates);
        self
    }

    /// The window and WebView settings (background color, custom head, and so on).
    pub fn with_desktop_config(mut self, config: dioxus_desktop::Config) -> Self {
        self.desktop = config;
        self
    }
}

/// A startup value taken when the page is served.
pub(crate) type StartupFn = Arc<dyn Fn() -> serde_json::Value + Send + Sync>;

static BACKEND: OnceLock<RwLock<String>> = OnceLock::new();

fn backend_slot() -> &'static RwLock<String> {
    BACKEND.get_or_init(Default::default)
}

/// Point the page's API requests at another backend, from the next request on.
pub fn set_backend(url: impl Into<String>) {
    let url = url.into();
    *backend_slot().write().unwrap_or_else(|e| e.into_inner()) =
        url.trim_end_matches('/').to_string();
}

/// The backend the page's API requests go to now: the one set here, or else the app's fullstack
/// server URL (`dioxus::fullstack::set_server_url`), read on every request so the app can move
/// it at run time.
pub fn backend() -> String {
    let set = backend_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    match set.is_empty() {
        true => dioxus_fullstack::get_server_url()
            .trim_end_matches('/')
            .to_string(),
        false => set,
    }
}

/// The host build's `dioxus::launch`: start the host with the app's launch configs. A
/// [`HostConfig`] among them is the base (else the default), and a desktop `Config` sets the
/// window. Never returns.
#[doc(hidden)]
pub fn launch_with_configs(configs: Vec<Box<dyn std::any::Any>>) -> ! {
    let mut host = None;
    let mut window = None;
    for config in configs {
        let config = match config.downcast::<HostConfig>() {
            Ok(config) => {
                host = Some(*config);
                continue;
            }
            Err(config) => config,
        };
        if let Ok(config) = config.downcast::<dioxus_desktop::Config>() {
            window = Some(*config);
        }
    }
    let mut host = host.unwrap_or_default();
    if let Some(window) = window {
        host.desktop = window;
    }
    launch(host)
}

/// Start the host server and show its page. Never returns.
pub fn launch(config: HostConfig) -> ! {
    set_backend(config.backend.clone());
    crate::pages::startup();
    crate::page_updates::configure_at_launch(config.page_updates);
    let (listener, port) = bind(&config.app_id);
    let secret = new_secret();

    // What libraries registered, then the app's own.
    let mut startup_fns: Vec<(String, StartupFn)> = inventory::iter::<HostStartup>()
        .map(|startup| {
            (
                startup.key.to_string(),
                Arc::new(startup.value) as StartupFn,
            )
        })
        .collect();
    startup_fns.extend(config.startup_fns);
    let routes = inventory::iter::<HostRoutes>()
        .map(|routes| (routes.0)())
        .chain(config.routes)
        .reduce(axum::Router::merge);

    let state = Arc::new(server::State {
        origin: format!("http://127.0.0.1:{port}"),
        secret: secret.clone(),
        startup: config.startup,
        startup_fns,
        page: Default::default(),
    });
    let router = server::router(state, routes);

    std::thread::Builder::new()
        .name("dioxus-hosted".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("the host runtime starts");
            crate::page_updates::started(runtime.handle().clone());
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener)
                    .expect("the host listener moves to tokio");
                if let Err(error) = axum::serve(listener, router).await {
                    tracing::error!("dioxus-hosted: the server stopped: {error}");
                }
            });
        })
        .expect("the host thread starts");

    let start = format!("http://127.0.0.1:{port}/__g3/enter?t={secret}");
    let desktop = config.desktop.with_start_url(start);
    dioxus_desktop::launch::launch(nothing, Vec::new(), vec![Box::new(desktop)])
}

/// The window's own root: the page is the web build, so the native tree renders nothing.
fn nothing() -> dioxus_vdom::Element {
    dioxus_vdom::VNode::empty()
}

/// The first free port of a few, starting at one derived from the app id.
fn bind(app_id: &str) -> (TcpListener, u16) {
    let first = preferred_port(app_id);
    for port in first..first + 8 {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => {
                listener
                    .set_nonblocking(true)
                    .expect("the host listener is non-blocking");
                if port != first {
                    // A new origin: the page starts with empty storage this launch.
                    tracing::warn!("dioxus-hosted: port {first} is taken, using {port}");
                }
                return (listener, port);
            }
            Err(_) => continue,
        }
    }
    panic!("dioxus-hosted: no free port in {first}..{}", first + 8);
}

/// FNV-1a of the app id, into 20000..60000.
fn preferred_port(app_id: &str) -> u16 {
    let mut hash: u32 = 0x811c9dc5;
    for byte in app_id.bytes() {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(0x01000193);
    }
    20000 + (hash % 40000) as u16
}

fn new_secret() -> String {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).expect("the OS has randomness");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn port_is_stable_and_in_range() {
        let port = super::preferred_port("net.gateway3.tawny");
        assert_eq!(port, super::preferred_port("net.gateway3.tawny"));
        assert!((20000..60000).contains(&port));
    }
}
