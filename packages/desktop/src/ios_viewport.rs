//! Keeps an iOS page that asks for `viewport-fit=cover` laid out edge to edge.
//!
//! WKWebView manages its scroll view's `contentInsetAdjustmentBehavior` itself: `.always` (the
//! page avoids the safe area) until the page's viewport meta tag says `viewport-fit=cover`, then
//! `.never`. It sizes the page's layout viewport from the safe area that behavior applies, but
//! only when its frame or bounds change, and switching the behavior is not such a change. A
//! WebView made full screen is sized once, before any page loads, so a page that asks for `cover`
//! keeps a layout viewport shrunk by the top and bottom safe area (839pt of a 932pt iPhone 16 Plus
//! screen) while being drawn from the top edge: the bottom of the app stops short and the window
//! background shows below it. Dioxus's own viewport tag has no `viewport-fit`, so every app that
//! adds `cover` later (as g3-ui does) hits this.
//!
//! The page reports its effective `viewport-fit` through IPC (see [`SCRIPT`]); [`apply`] sets the
//! behavior WebKit would pick and resizes the WebView so the layout viewport is computed again.
//! `env(safe-area-inset-*)` keeps reporting the insets under `cover`. A page that never asks for
//! `cover` reports `auto`, which matches what WebKit already chose, so nothing changes for it.

use objc2::rc::Retained;
use objc2_ui_kit::{UIScrollView, UIScrollViewContentInsetAdjustmentBehavior};
use wry::{WebView, WebViewExtIOS as _};

/// The IPC method the page reports its `viewport-fit` with.
pub(crate) const METHOD: &str = "ios_viewport_fit";

/// Reports the effective (last) viewport meta tag's `viewport-fit` on load and on every change.
pub(crate) const SCRIPT: &str = r#"
(function () {
    var reported = null;
    function report() {
        var tags = document.querySelectorAll('meta[name="viewport"]');
        var content = tags.length ? tags[tags.length - 1].getAttribute("content") || "" : "";
        var cover = /(^|[\s,;])viewport-fit\s*=\s*cover\b/i.test(content);
        if (cover === reported || !window.ipc) return;
        reported = cover;
        window.ipc.postMessage(JSON.stringify({ method: "ios_viewport_fit", params: { cover: cover } }));
    }
    function isMeta(node) {
        return node.nodeName === "META" || (node.querySelector && node.querySelector("meta"));
    }
    function touchesMeta(mutation) {
        if (mutation.type === "attributes") return mutation.target.nodeName === "META";
        return Array.prototype.some.call(mutation.addedNodes, isMeta)
            || Array.prototype.some.call(mutation.removedNodes, isMeta);
    }
    function observe() {
        report();
        new MutationObserver(function (mutations) {
            if (mutations.some(touchesMeta)) report();
        }).observe(document.documentElement, {
            subtree: true,
            childList: true,
            attributes: true,
            attributeFilter: ["content", "name"],
        });
    }
    if (document.documentElement) observe();
    else document.addEventListener("DOMContentLoaded", observe);
})();
"#;

/// Applies the page's `viewport-fit` to the WebView's scroll view.
pub(crate) fn apply(webview: &WebView, params: serde_json::Value) {
    let Some(cover) = params.get("cover").and_then(|cover| cover.as_bool()) else {
        return;
    };
    let behavior = if cover {
        UIScrollViewContentInsetAdjustmentBehavior::Never
    } else {
        UIScrollViewContentInsetAdjustmentBehavior::Always
    };

    let wk_webview = webview.webview();
    // SAFETY: `scrollView` is a WKWebView property that always returns its UIScrollView, and IPC
    // messages are handled on the main thread.
    let scroll_view: Retained<UIScrollView> = unsafe { objc2::msg_send![&*wk_webview, scrollView] };
    let current = scroll_view.contentInsetAdjustmentBehavior();
    if !cover && current == behavior {
        // What the WebView was sized for: a page that never asks for `cover` is left alone.
        return;
    }
    // WebKit may already have switched to `.never` by itself (the page's layer tree can commit
    // before this message arrives), which still leaves the stale size, so resize either way.
    if current != behavior {
        scroll_view.setContentInsetAdjustmentBehavior(behavior);
    }

    // WebKit recomputes the layout viewport when its frame changes. Change the height and put it
    // back in the same turn of the run loop, so nothing is drawn at the intermediate size.
    let frame = wk_webview.frame();
    let mut nudged = frame;
    nudged.size.height -= 1.0;
    wk_webview.setFrame(nudged);
    wk_webview.setFrame(frame);
}
