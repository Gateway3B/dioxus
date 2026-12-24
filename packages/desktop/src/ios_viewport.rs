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
//!
//! An element made full screen moves the WebView to a window of WebKit's. When full screen ends,
//! WebKit resets the behavior to `.automatic`, which put the whole page a status bar's height too
//! low, so [`ViewportFit`] applies it again once that window is gone.

use crate::ios_keyboard::{Observer, observe};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2_foundation::{NSNotificationCenter, NSOperationQueue};
use objc2_ui_kit::{
    UIScrollView, UIScrollViewContentInsetAdjustmentBehavior, UIView,
    UIWindowDidBecomeHiddenNotification,
};
use std::{cell::Cell, rc::Rc};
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

/// Applies the page's `viewport-fit` to the WebView, for as long as it is kept.
pub(crate) struct ViewportFit {
    cover: Rc<Cell<bool>>,
    _window_hidden: Observer,
}

impl ViewportFit {
    pub(crate) fn new(webview: &WebView) -> Self {
        let cover = Rc::new(Cell::new(false));
        let view = webview.webview();
        let wanted = cover.clone();
        let window_hidden = observe(
            &NSNotificationCenter::defaultCenter(),
            // SAFETY: this is UIKit's constant for the name of its notification.
            unsafe { UIWindowDidBecomeHiddenNotification },
            move |_| {
                if !wanted.get() {
                    return;
                }
                // WebKit is still putting the WebView back.
                let view = view.clone();
                let block = RcBlock::new(move || {
                    let never = UIScrollViewContentInsetAdjustmentBehavior::Never;
                    if scroll_view(&view).contentInsetAdjustmentBehavior() != never {
                        fit(&view, never);
                    }
                });
                // SAFETY: UIKit hides windows on the main thread, and the main queue runs the block
                // there too, where the view it holds belongs.
                unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
            },
        );
        Self {
            cover,
            _window_hidden: window_hidden,
        }
    }

    /// Handles what [`SCRIPT`] reports.
    pub(crate) fn apply(&self, webview: &WebView, params: serde_json::Value) {
        let Some(cover) = params.get("cover").and_then(|cover| cover.as_bool()) else {
            return;
        };
        self.cover.set(cover);
        let behavior = if cover {
            UIScrollViewContentInsetAdjustmentBehavior::Never
        } else {
            UIScrollViewContentInsetAdjustmentBehavior::Always
        };
        let webview = webview.webview();
        if !cover && scroll_view(&webview).contentInsetAdjustmentBehavior() == behavior {
            // What the WebView was sized for: a page that never asks for `cover` is left alone.
            return;
        }
        fit(&webview, behavior);
    }
}

fn scroll_view(webview: &UIView) -> Retained<UIScrollView> {
    // SAFETY: `scrollView` is a WKWebView property that always returns its UIScrollView, and every
    // caller runs on the main thread.
    unsafe { objc2::msg_send![webview, scrollView] }
}

fn fit(webview: &UIView, behavior: UIScrollViewContentInsetAdjustmentBehavior) {
    // WebKit may already have switched to `.never` by itself (the page's layer tree can commit
    // before this message arrives), which still leaves the stale size, so resize either way.
    let scroll_view = scroll_view(webview);
    if scroll_view.contentInsetAdjustmentBehavior() != behavior {
        scroll_view.setContentInsetAdjustmentBehavior(behavior);
    }

    // WebKit recomputes the layout viewport when its frame changes. Change the height and put it
    // back in the same turn of the run loop, so nothing is drawn at the intermediate size.
    let frame = webview.frame();
    let mut nudged = frame;
    nudged.size.height -= 1.0;
    webview.setFrame(nudged);
    webview.setFrame(frame);
}
