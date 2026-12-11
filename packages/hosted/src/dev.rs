//! `dx serve --hosted`: the page comes from the devserver instead of the bundle, so a change to
//! the app reloads or hot-patches the page as it does on the web, without reinstalling the app.
//!
//! dx bakes the devserver's address into the host (`DIOXUS_HOSTED_DEVSERVER`), reachable from the
//! device through `adb reverse`. The host stays the page's origin: it forwards the page's files
//! and the devtools socket (`/_dioxus`) to the devserver, and everything else to the backend as
//! usual.

use axum::{
    body::Body,
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use dioxus_fullstack::reqwest;
use futures_util::TryStreamExt;

/// The devserver, such as `http://127.0.0.1:8080`, in a `dx serve --hosted` build.
pub(crate) const DEVSERVER: Option<&str> = option_env!("DIOXUS_HOSTED_DEVSERVER");

/// The page's own files, which the devserver has: its assets and wasm, the devtools socket, and
/// files at the root (a favicon). The backend's paths are deeper than one segment.
pub(crate) fn is_page_path(path: &str) -> bool {
    let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
    let root_file = !path[1..].contains('/') && first.contains('.');
    matches!(first, "assets" | "wasm" | "_dioxus") || root_file
}

fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(reqwest::Client::new)
}

/// The devserver's index, read afresh for each load: it changes with every rebuild, and while a
/// build runs it is dx's loading page, which reloads itself once the build is ready. dx never
/// ends that page's body (so test runners keep waiting), so this stops at `</html>`.
pub(crate) async fn index(devserver: &str) -> Option<String> {
    use futures_util::StreamExt;

    let answer = client()
        .get(format!("{devserver}/index.html"))
        .header(header::ACCEPT, "text/html")
        .send()
        .await
        .ok()?;
    let mut body = Vec::new();
    let mut stream = answer.bytes_stream();
    while let Some(chunk) = stream.next().await {
        body.extend_from_slice(&chunk.ok()?);
        if body.trim_ascii_end().ends_with(b"</html>") {
            break;
        }
    }
    String::from_utf8(body).ok()
}

/// A file of the page, from the devserver, with its own headers (it marks them uncached).
pub(crate) async fn file(devserver: &str, request: Request) -> Response {
    let path = request
        .uri()
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/");
    let url = format!("{devserver}{path}");
    let answer = match client()
        .request(request.method().clone(), &url)
        .send()
        .await
    {
        Ok(answer) => answer,
        Err(error) => {
            tracing::warn!("dioxus-hosted: the devserver did not answer {url}: {error}");
            return (StatusCode::BAD_GATEWAY, "dx serve is not reachable.").into_response();
        }
    };
    let mut response = Response::builder().status(answer.status());
    for (name, value) in answer.headers() {
        if matches!(
            name.as_str(),
            "connection" | "transfer-encoding" | "content-length"
        ) {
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

/// The devtools socket: the page's hot reloads and patches come down it, its logs go up.
#[cfg(all(feature = "devtools", not(target_arch = "wasm32")))]
pub(crate) async fn socket(
    upgrade: axum::extract::ws::WebSocketUpgrade,
    uri: axum::http::Uri,
) -> Response {
    use axum::extract::ws::Message as Page;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as Dev;

    let Some(devserver) = DEVSERVER else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let path = uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/_dioxus");
    let url = format!("{}{path}", devserver.replacen("http", "ws", 1));

    upgrade.on_upgrade(move |page| async move {
        let dev = match tokio_tungstenite::connect_async(&url).await {
            Ok((dev, _)) => dev,
            Err(error) => {
                tracing::warn!("dioxus-hosted: the devserver socket {url} failed: {error}");
                return;
            }
        };
        let (mut to_page, mut from_page) = page.split();
        let (mut to_dev, mut from_dev) = dev.split();

        let up = async {
            while let Some(Ok(message)) = from_page.next().await {
                let message = match message {
                    Page::Text(text) => Dev::Text(text.as_str().into()),
                    Page::Binary(bytes) => Dev::Binary(bytes),
                    Page::Ping(bytes) => Dev::Ping(bytes),
                    Page::Pong(bytes) => Dev::Pong(bytes),
                    Page::Close(_) => break,
                };
                if to_dev.send(message).await.is_err() {
                    break;
                }
            }
        };
        let down = async {
            while let Some(Ok(message)) = from_dev.next().await {
                let message = match message {
                    Dev::Text(text) => Page::Text(text.as_str().into()),
                    Dev::Binary(bytes) => Page::Binary(bytes),
                    Dev::Ping(bytes) => Page::Ping(bytes),
                    Dev::Pong(bytes) => Page::Pong(bytes),
                    Dev::Close(_) | Dev::Frame(_) => break,
                };
                if to_page.send(message).await.is_err() {
                    break;
                }
            }
        };
        // Either side closing ends both, so the page sees the devserver go and reconnects.
        tokio::select! {
            _ = up => {}
            _ = down => {}
        }
    })
}

#[cfg(test)]
mod tests {
    use super::is_page_path;

    #[test]
    fn page_paths_go_to_the_devserver() {
        assert!(is_page_path("/assets/app-dxh1.js"));
        assert!(is_page_path("/wasm/app_bg.wasm"));
        assert!(is_page_path("/_dioxus"));
        assert!(is_page_path("/favicon.ico"));
        assert!(!is_page_path("/api/v1/feed"));
        assert!(!is_page_path("/"));
        assert!(!is_page_path("/feed"));
        assert!(!is_page_path("/proxy/stream.mp4"));
    }
}
