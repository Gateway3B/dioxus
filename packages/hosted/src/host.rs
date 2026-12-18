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

/// The port the origin (and so the page's storage) lives on: the app id's preferred port,
/// else the first free one of a few fallbacks, else whatever port the OS gives.
fn bind(app_id: &str) -> (TcpListener, u16) {
    let candidates = candidate_ports(app_id);
    let first = candidates[0];
    let bound = candidates
        .iter()
        .find_map(|&port| Some((TcpListener::bind(("127.0.0.1", port)).ok()?, port)))
        .or_else(|| {
            let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
            let port = listener.local_addr().ok()?.port();
            Some((listener, port))
        });
    let Some((listener, port)) = bound else {
        panic!("dioxus-hosted: no port on 127.0.0.1 can be bound, not even one the OS picks");
    };
    listener
        .set_nonblocking(true)
        .expect("the host listener is non-blocking");
    if port != first {
        // A new origin: the page starts with empty storage this launch.
        tracing::warn!("dioxus-hosted: port {first} is taken, using {port}");
    }
    (listener, port)
}

const PORT_BASE: u16 = 20000;
const PORT_SPAN: u16 = 40000;
/// How many fallbacks follow the preferred port.
const FALLBACKS: u16 = 8;
/// How far apart the fallbacks are. Windows reserves ports for Hyper-V and WSL in blocks of
/// 100, often several side by side (`netsh int ipv4 show excludedportrange protocol=tcp`), so
/// neighbours of a taken port are often all reserved. A prime over 1000 puts each fallback in
/// a different block.
const FALLBACK_STRIDE: u16 = 1009;

/// The preferred port first (it keeps the origin, and so the page's storage, from launch to
/// launch), then fallbacks spread over the range, each the same every launch.
fn candidate_ports(app_id: &str) -> Vec<u16> {
    let first = preferred_port(app_id);
    (0..=FALLBACKS)
        .map(|i| {
            let offset = (first - PORT_BASE) as u32 + i as u32 * FALLBACK_STRIDE as u32;
            PORT_BASE + (offset % PORT_SPAN as u32) as u16
        })
        .collect()
}

/// FNV-1a of the app id, into 20000..60000.
fn preferred_port(app_id: &str) -> u16 {
    let mut hash: u32 = 0x811c9dc5;
    for byte in app_id.bytes() {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(0x01000193);
    }
    PORT_BASE + (hash % PORT_SPAN as u32) as u16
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

    #[test]
    fn fallbacks_escape_reserved_blocks() {
        // A Windows machine's Hyper-V/WSL reservations, where tawny's preferred port 54734
        // sits just below a reserved block: the old fallbacks, 54735..54741, were all in it.
        let reserved = [
            49693..=49792,
            49893..=49992,
            50000..=50059,
            50060..=50159,
            50160..=50259,
            50279..=50378,
            54611..=54710,
            54735..=54834,
            55755..=55854,
            55855..=55954,
            55955..=56054,
            56055..=56154,
            56155..=56254,
        ];
        let candidates = super::candidate_ports("net.gateway3.tawny");
        assert_eq!(candidates[0], 54734);
        assert_eq!(candidates, super::candidate_ports("net.gateway3.tawny"));
        assert_eq!(candidates.len(), 1 + super::FALLBACKS as usize);
        for &port in &candidates {
            assert!((20000..60000).contains(&port), "{port} is out of range");
        }
        let mut sorted = candidates.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            candidates.len(),
            "candidates repeat: {candidates:?}"
        );
        let free = candidates[1..]
            .iter()
            .filter(|&&port| !reserved.iter().any(|range| range.contains(&port)))
            .count();
        assert!(
            free >= 6,
            "too few fallbacks outside reserved blocks: {candidates:?}"
        );
    }

    #[test]
    fn fallbacks_wrap_inside_the_range() {
        // Whatever the preferred port, fallbacks stay in 20000..60000 and never repeat.
        for app_id in ["a", "b", "net.gateway3.tawny", "com.example.app", "x.y.z"] {
            let candidates = super::candidate_ports(app_id);
            assert!(candidates.iter().all(|p| (20000..60000).contains(p)));
            let mut sorted = candidates.clone();
            sorted.sort();
            sorted.dedup();
            assert_eq!(sorted.len(), candidates.len());
        }
    }

    #[test]
    fn bind_survives_a_taken_preferred_port() {
        let app_id = "net.gateway3.bind-test";
        let preferred = super::preferred_port(app_id);
        // Hold the preferred port (if something else already does, that also tests this).
        let _held = std::net::TcpListener::bind(("127.0.0.1", preferred));
        let (_listener, port) = super::bind(app_id);
        assert_ne!(port, preferred);
    }

    #[test]
    fn bind_falls_back_to_an_os_port() {
        let app_id = "net.gateway3.bind-fallback-test";
        let candidates = super::candidate_ports(app_id);
        // Hold every candidate; one we cannot bind is reserved or taken, which is as good.
        let _held: Vec<_> = candidates
            .iter()
            .filter_map(|&port| std::net::TcpListener::bind(("127.0.0.1", port)).ok())
            .collect();
        let (_listener, port) = super::bind(app_id);
        assert!(
            !candidates.contains(&port),
            "{port} is a candidate: {candidates:?}"
        );
    }
}
