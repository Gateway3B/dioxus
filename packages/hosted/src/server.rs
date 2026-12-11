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

use crate::www;

/// The cookie that proves a request comes from the app's own WebView.
const SESSION_COOKIE: &str = "g3host";
const ENTER_PATH: &str = "/__g3/enter";
/// Bumped when the page and the host stop understanding each other.
const ABI_VERSION: u32 = 1;

pub(crate) struct State {
    pub(crate) origin: String,
    pub(crate) secret: String,
    pub(crate) startup: serde_json::Value,
}

pub(crate) fn router(state: Arc<State>, routes: Option<Router>) -> Router {
    let mut router = Router::new().route(ENTER_PATH, get(enter));
    if let Some(routes) = routes {
        router = router.merge(routes);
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

#[derive(serde::Deserialize)]
struct Enter {
    t: String,
}

/// The WebView's first load: trade the launch secret for the session cookie.
async fn enter(Extension(state): Extension<Arc<State>>, Query(query): Query<Enter>) -> Response {
    if !constant_time_eq(query.t.as_bytes(), state.secret.as_bytes()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let cookie = format!(
        "{SESSION_COOKIE}={}; Path=/; HttpOnly; SameSite=Strict",
        state.secret
    );
    Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, "/")
        .header(header::SET_COOKIE, cookie)
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::empty())
        .expect("a valid redirect")
}

/// A file of the web build, the page itself for a navigation, or else the backend's answer.
async fn page_or_backend(Extension(state): Extension<Arc<State>>, request: Request) -> Response {
    let path = request.uri().path().to_string();
    let read = matches!(*request.method(), Method::GET | Method::HEAD);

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

/// The web build's index, with the startup state the page reads before its first render.
async fn index(state: &State) -> Response {
    let Some(html) = tokio::task::spawn_blocking(|| www::read("index.html"))
        .await
        .ok()
        .flatten()
    else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            "This build has no page: build it with `dx build --hosted`.",
        )
            .into_response();
    };
    let html = String::from_utf8_lossy(&html);

    let host = serde_json::json!({
        "abi": ABI_VERSION,
        "platform": std::env::consts::OS,
        "app": state.startup,
    });
    // `</` cannot end the script early inside a JSON string.
    let script = format!(
        "<script>window.__g3host={};</script>",
        host.to_string().replace("</", "<\\/")
    );
    let html = match html.find("<head>") {
        Some(at) => format!("{}{script}{}", &html[..at + 6], &html[at + 6..]),
        None => format!("{script}{html}"),
    };

    Response::builder()
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(html))
        .expect("a valid page response")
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
