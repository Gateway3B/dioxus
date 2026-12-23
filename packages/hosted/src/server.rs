//! The host's HTTP server: the WebView's only way in, the web build, and the backend proxy.

use std::sync::Arc;

use axum::{
    Extension, Router,
    body::Body,
    extract::{Query, Request},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use dioxus_fullstack::reqwest;
use futures_util::TryStreamExt;

use crate::{dev, www};

/// The cookie that proves a request comes from the app's own WebView.
const SESSION_COOKIE: &str = "g3host";
const ENTER_PATH: &str = "/__g3/enter";
const READY_PATH: &str = "/__g3/ready";

pub(crate) struct State {
    pub(crate) origin: String,
    pub(crate) secret: String,
    pub(crate) startup: serde_json::Map<String, serde_json::Value>,
    pub(crate) startup_fns: Vec<(String, crate::StartupFn)>,
    /// The bundle's index, once the first request read it; `None` when the bundle has none.
    pub(crate) page: std::sync::OnceLock<Option<Template>>,
}

pub(crate) fn router(state: Arc<State>, routes: Option<Router>) -> Router {
    let mut router = Router::new()
        .route(ENTER_PATH, get(enter))
        .route("/__host/fn/{*name}", axum::routing::post(host_fn))
        .route(READY_PATH, axum::routing::post(ready));
    if let Some(routes) = routes {
        router = router.merge(routes);
    }
    #[cfg(all(feature = "devtools", not(target_arch = "wasm32")))]
    if dev::DEVSERVER.is_some() {
        router = router
            .route("/_dioxus", get(dev::socket))
            .route("/_dioxus/{*rest}", get(dev::socket));
    }
    router
        .fallback(page_or_backend)
        .layer(middleware::from_fn(guard))
        .layer(Extension(state))
}

/// Only the WebView gets in: the right Host (no DNS rebinding), and the per-launch session
/// cookie, which only the WebView's first load can get. Host calls also refuse other origins.
async fn guard(Extension(state): Extension<Arc<State>>, request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok());
    if host != state.origin.strip_prefix("http://") {
        return StatusCode::FORBIDDEN.into_response();
    }

    if request.uri().path() == ENTER_PATH {
        return next.run(request).await;
    }

    if cookie(request.headers(), SESSION_COOKIE) != Some(state.secret.as_str()) {
        return (StatusCode::FORBIDDEN, "Open the app to see this page.").into_response();
    }

    let host_call = request.uri().path().starts_with("/__");
    if host_call && request.method() != Method::GET {
        let origin = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|o| o.to_str().ok());
        if origin.is_some_and(|origin| origin != state.origin) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }

    next.run(request).await
}

/// A `#[host]` function, called by the page with its arguments as JSON.
async fn host_fn(
    axum::extract::Path(name): axum::extract::Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let Some(function) = inventory::iter::<crate::HostFn>().find(|function| function.name == name)
    else {
        return (
            StatusCode::NOT_FOUND,
            format!("The app has no host function {name}."),
        )
            .into_response();
    };
    match (function.call)(body.to_vec()).await {
        Ok(answer) => ([(header::CONTENT_TYPE, "application/json")], answer).into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, error).into_response(),
    }
}

/// The page's first render is done: an installed over-the-air page has come up (`pages`).
async fn ready() -> StatusCode {
    tokio::task::spawn_blocking(crate::pages::mark_ready)
        .await
        .ok();
    StatusCode::NO_CONTENT
}

#[derive(serde::Deserialize)]
struct Enter {
    t: String,
}

/// The WebView's first load: trade the launch secret for the session cookie, and answer with
/// the page itself rather than a redirect to it, which would cost a round trip on every launch.
/// The page moves its address to `/` before the app reads it.
async fn enter(Extension(state): Extension<Arc<State>>, Query(query): Query<Enter>) -> Response {
    if !constant_time_eq(query.t.as_bytes(), state.secret.as_bytes()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    // A build made for measuring can hold the first page, so a tracer can attach to the
    // WebView's fresh renderer before the page loads into it.
    if let Some(ms) = option_env!("DIOXUS_HOSTED_HOLD_ENTER_MS").and_then(|ms| ms.parse().ok()) {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
    let cookie = format!(
        "{SESSION_COOKIE}={}; Path=/; HttpOnly; SameSite=Strict",
        state.secret
    );
    let mut response = index(&state).await;
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// A file of the web build, the page itself for a navigation, or else the backend's answer.
async fn page_or_backend(Extension(state): Extension<Arc<State>>, request: Request) -> Response {
    let path = request.uri().path().to_string();
    let read = matches!(*request.method(), Method::GET | Method::HEAD);

    if let Some(devserver) = dev::DEVSERVER {
        if read && dev::is_page_path(&path) {
            return dev::file(devserver, request).await;
        }
        if read && (path == "/" || path == "/index.html" || is_navigation(request.headers())) {
            return index(&state).await;
        }
        return proxy(request).await;
    }

    // A debug page's devtools socket: with no devserver it has nobody to talk to, and the
    // backend must not answer for one.
    if path.starts_with("/_dioxus") {
        return StatusCode::NOT_FOUND.into_response();
    }

    if read && path != "/" && path != "/index.html" {
        let file = tokio::task::spawn_blocking({
            let path = path.clone();
            move || www::read(&path)
        })
        .await
        .ok()
        .flatten();
        if let Some(bytes) = file {
            return static_file(&path, bytes);
        }
        // The WebView asks for a root icon on every load; one the web build lacks is not the
        // backend's to answer, and asking it only logs a failed request when there is none.
        if path == "/favicon.ico" {
            return StatusCode::NOT_FOUND.into_response();
        }
    }

    if read && is_navigation(request.headers()) {
        return index(&state).await;
    }

    proxy(request).await
}

fn is_navigation(headers: &HeaderMap) -> bool {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if let Some(mode) = header("sec-fetch-mode") {
        return mode == "navigate";
    }
    header("accept").is_some_and(|accept| accept.contains("text/html"))
}

fn static_file(path: &str, bytes: Vec<u8>) -> Response {
    // dx puts a content hash in every bundled asset's name.
    let cache = if path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Response::builder()
        .header(header::CONTENT_TYPE, www::mime(path))
        .header(header::CACHE_CONTROL, cache)
        .body(Body::from(bytes))
        .expect("a valid file response")
}

/// The web build's index, with the startup state the page reads before its first render. The
/// bundle's part is read once per launch; the startup state is taken afresh for each load, since
/// some of it (the system's dark mode) can change while the host runs.
async fn index(state: &Arc<State>) -> Response {
    if let Some(devserver) = dev::DEVSERVER {
        let Some(html) = dev::index(devserver).await else {
            return (StatusCode::BAD_GATEWAY, "dx serve is not reachable.").into_response();
        };
        // No preload: the wasm changes name with every build, and dev builds are not timed.
        let page = render_index(state, &template(html, String::new()));
        return Response::builder()
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from(page))
            .expect("a valid page response");
    }
    let page = {
        let state = state.clone();
        tokio::task::spawn_blocking(move || {
            let template = state.page.get_or_init(read_template).clone()?;
            Some(render_index(&state, &template))
        })
        .await
        .ok()
        .flatten()
    };
    let Some(html) = page else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "This build has no page: build it with `dx build --hosted`.",
        )
            .into_response();
    };

    Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(html))
        .expect("a valid page response")
}

/// The index split where the host's head goes, with the wasm preload already in the second half.
#[derive(Clone)]
pub(crate) struct Template {
    before: String,
    after: String,
}

fn read_template() -> Option<Template> {
    let html = String::from_utf8_lossy(&www::read("index.html")?).into_owned();
    // The wasm starts downloading with the page, not after the loader script has run.
    let preload = main_wasm(&html)
        .map(|wasm| format!("<link rel=\"preload\" href=\"{wasm}\" as=\"fetch\" crossorigin>"))
        .unwrap_or_default();
    Some(template(html, preload))
}

fn template(html: String, preload: String) -> Template {
    let at = html.find("<head>").map(|at| at + 6).unwrap_or(0);
    Template {
        before: html[..at].to_string(),
        after: format!("{preload}{}", &html[at..]),
    }
}

fn render_index(state: &State, template: &Template) -> String {
    let mut app = state.startup.clone();
    for (key, value) in &state.startup_fns {
        app.insert(key.clone(), value());
    }
    let host = serde_json::json!({
        "abi": crate::pages::ABI,
        "platform": std::env::consts::OS,
        "page": crate::pages::serving(),
        "app": app,
    });
    // Ahead of everything else in the head:
    // - the address becomes `/`, so the app's router never sees the enter URL;
    // - `__g3host`, read synchronously at boot (`</` cannot end the script early in JSON);
    // - IndexedDB's backing store starts opening now, in parallel with the wasm, instead of when
    //   the app's first cached read asks for it.
    let head = format!(
        "<script>if(location.pathname==={ENTER_PATH:?})history.replaceState(null,\"\",\"/\");\
         window.__g3host={};\
         try{{indexedDB.databases()}}catch(e){{}}</script>",
        host.to_string().replace("</", "<\\/")
    );
    format!("{}{head}{}", template.before, template.after)
}

/// The wasm the page's loader fetches: dx writes it into the loader as `module_or_path:"<url>"`.
fn main_wasm(index: &str) -> Option<String> {
    let at = index.find("<script type=\"module\"")?;
    let src = index[at..].split("src=\"").nth(1)?.split('"').next()?;
    let loader = www::read(src.trim_start_matches("/./"))?;
    let loader = String::from_utf8_lossy(&loader);
    let wasm = loader
        .split("module_or_path:\"")
        .nth(1)?
        .split('"')
        .next()?;
    wasm.ends_with(".wasm").then(|| wasm.to_string())
}

/// Headers that belong to one hop, or to the page's side, and never cross the proxy.
const NOT_FORWARDED: &[&str] = &[
    "host",
    "origin",
    "referer",
    "cookie",
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "content-length",
];

/// Forward the request to the backend through the native client, whose cookie jar holds the
/// session (and keeps any cookie the backend sets). Bodies stream both ways.
async fn proxy(request: Request) -> Response {
    let backend = crate::backend();
    if backend.is_empty() {
        return (StatusCode::BAD_GATEWAY, "No server is chosen.").into_response();
    }
    let path = request
        .uri()
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/");
    let url = format!("{backend}{path}");

    let websocket = request
        .headers()
        .get(header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"));
    if websocket {
        return proxy_websocket(request, url).await;
    }

    let client = dioxus_fullstack::GLOBAL_REQUEST_CLIENT
        .get_or_init(dioxus_fullstack::ClientRequest::new_reqwest_client);
    let (parts, body) = request.into_parts();

    let mut outgoing = client.request(parts.method.clone(), &url);
    for (name, value) in parts.headers.iter() {
        let name = name.as_str();
        if NOT_FORWARDED.contains(&name) || name.starts_with("sec-fetch-") {
            continue;
        }
        outgoing = outgoing.header(name, value);
    }
    if !matches!(parts.method, Method::GET | Method::HEAD) {
        outgoing = outgoing.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }

    let answer = match outgoing.send().await {
        Ok(answer) => answer,
        Err(error) => {
            tracing::warn!("dioxus-hosted: {url} failed: {error}");
            return (StatusCode::BAD_GATEWAY, "The server could not be reached.").into_response();
        }
    };

    let mut response = Response::builder().status(answer.status());
    for (name, value) in answer.headers().iter() {
        let name = name.as_str();
        if name == "set-cookie" || NOT_FORWARDED.contains(&name) {
            continue;
        }
        response = response.header(name, value);
    }
    let stream = answer
        .bytes_stream()
        .map_err(|error| std::io::Error::other(error.to_string()));
    response
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

/// A WebSocket to the backend (a fullstack websocket server function, say): the page's
/// handshake goes on through the native client, so the session cookie rides along as it does
/// for every other request, and once the backend switches protocols the two connections are
/// joined byte for byte. The backend's answer to the handshake is the page's, so nothing here
/// speaks WebSocket itself.
async fn proxy_websocket(mut request: Request, url: String) -> Response {
    let client = dioxus_fullstack::GLOBAL_REQUEST_CLIENT
        .get_or_init(dioxus_fullstack::ClientRequest::new_reqwest_client);
    let page = hyper::upgrade::on(&mut request);

    // An upgrade is HTTP/1.1's; the handshake headers (`upgrade`, `connection`,
    // `sec-websocket-*`) go through, the page's own origin and cookies do not.
    let mut outgoing = client.get(&url).version(axum::http::Version::HTTP_11);
    for (name, value) in request.headers() {
        let name = name.as_str();
        if matches!(
            name,
            "host" | "origin" | "referer" | "cookie" | "content-length"
        ) || name.starts_with("sec-fetch-")
        {
            continue;
        }
        outgoing = outgoing.header(name, value);
    }
    let answer = match outgoing.send().await {
        Ok(answer) => answer,
        Err(error) => {
            tracing::warn!("dioxus-hosted: websocket {url} failed: {error}");
            return (StatusCode::BAD_GATEWAY, "The server could not be reached.").into_response();
        }
    };
    if answer.status() != StatusCode::SWITCHING_PROTOCOLS {
        let status = answer.status();
        let body = answer.bytes().await.unwrap_or_default();
        return (status, body).into_response();
    }

    let mut response = Response::builder().status(StatusCode::SWITCHING_PROTOCOLS);
    for (name, value) in answer.headers() {
        if name.as_str() != "set-cookie" {
            response = response.header(name, value);
        }
    }
    tokio::spawn(async move {
        let (Ok(page), Ok(mut backend)) = (page.await, answer.upgrade().await) else {
            tracing::warn!("dioxus-hosted: websocket {url} could not be joined");
            return;
        };
        let mut page = hyper_util::rt::TokioIo::new(page);
        let _ = tokio::io::copy_bidirectional(&mut page, &mut backend).await;
    });
    response
        .body(Body::empty())
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value: &HeaderValue| value.to_str().ok())
        .flat_map(|header| header.split(';'))
        .find_map(|pair| {
            let (key, value) = pair.trim().split_once('=')?;
            (key == name).then_some(value)
        })
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        extract::ws::{Message, WebSocketUpgrade},
        routing::get,
    };
    use futures_util::{SinkExt, StreamExt};

    async fn serve(router: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("127.0.0.1:{}", address.port())
    }

    /// A page's WebSocket reaches the backend through the proxy, both ways.
    #[tokio::test(flavor = "multi_thread")]
    async fn websockets_reach_the_backend() {
        dioxus_fullstack::install_default_crypto_provider();
        let backend = serve(Router::new().route(
            "/api/echo",
            get(|upgrade: WebSocketUpgrade| async move {
                upgrade.on_upgrade(|mut socket| async move {
                    while let Some(Ok(Message::Text(text))) = socket.recv().await {
                        let reply = format!("echo {}", text.as_str());
                        if socket.send(Message::Text(reply.into())).await.is_err() {
                            return;
                        }
                    }
                })
            }),
        ))
        .await;
        crate::set_backend(format!("http://{backend}"));
        let host = serve(Router::new().fallback(super::proxy)).await;

        let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{host}/api/echo"))
            .await
            .expect("the proxy upgrades the page's socket");
        socket
            .send(tokio_tungstenite::tungstenite::Message::Text(
                "hello".into(),
            ))
            .await
            .unwrap();
        let reply = socket.next().await.unwrap().unwrap();
        assert_eq!(reply.into_text().unwrap().as_str(), "echo hello");
    }

    /// The status of a `POST`, over a plain socket so that every header is the caller's.
    async fn post(address: std::net::SocketAddr, path: &str, headers: &[(&str, &str)]) -> u16 {
        let mut request = format!("POST {path} HTTP/1.1\r\ncontent-length: 0\r\n");
        for (name, value) in headers {
            request += &format!("{name}: {value}\r\n");
        }
        request += "connection: close\r\n\r\n";
        tokio::task::spawn_blocking(move || {
            use std::io::{Read, Write};
            let mut socket = std::net::TcpStream::connect(address).unwrap();
            socket.write_all(request.as_bytes()).unwrap();
            let mut answer = String::new();
            socket.read_to_string(&mut answer).unwrap();
            answer.split(' ').nth(1).unwrap().parse().unwrap()
        })
        .await
        .unwrap()
    }

    /// A route a library or the app adds is behind the same guard as the host's own calls: it
    /// may hand out the app's files, and any app on the phone can reach the port.
    #[tokio::test(flavor = "multi_thread")]
    async fn added_routes_answer_only_the_page() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let origin = format!("http://{address}");
        let state = Arc::new(super::State {
            origin: origin.clone(),
            secret: "secret".into(),
            startup: Default::default(),
            startup_fns: Vec::new(),
            page: Default::default(),
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let routes = Router::new().route(
            "/__g3/files/{action}",
            axum::routing::post(move || async move {
                counted.fetch_add(1, Ordering::SeqCst);
            }),
        );
        let router = super::router(state, Some(routes));
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let path = "/__g3/files/save?id=1&name=a&mime=b&path=/data/secrets";
        let host = ("host", origin.strip_prefix("http://").unwrap());
        let cookie = ("cookie", "g3host=secret");
        let page = ("origin", origin.as_str());
        for refused in [
            &[host][..],
            &[host, page],
            &[host, page, ("cookie", "g3host=guess")],
            &[host, cookie, ("origin", "https://example.com")],
            &[host, cookie, ("origin", "null")],
            &[("host", "example.com"), cookie, page],
        ] {
            assert_eq!(post(address, path, refused).await, 403, "{refused:?}");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "a refused call reached it");
        assert_eq!(post(address, path, &[host, cookie, page]).await, 200);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
