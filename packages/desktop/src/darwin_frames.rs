//! Lets the frames of a page load on macOS and iOS.
//!
//! WebKit asks before every page load, also for a frame inside the page, and names the frame. wry
//! hands on the address only, so the navigation handler took an `<iframe>` of another site for a
//! link that leaves the app: the site opened in the web browser and the frame stayed empty.
//! WebView2 asks its handler about the page itself and nothing else. To get the same here, a
//! frame's web addresses are allowed before wry's delegate sees the question.

use block2::Block;
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyObject, Imp, Sel},
    sel,
};
use objc2_foundation::{NSString, NSURLRequest};
use std::sync::OnceLock;
use wry::WebView;
#[cfg(target_os = "ios")]
use wry::WebViewExtIOS as _;
#[cfg(target_os = "macos")]
use wry::WebViewExtMacOS as _;

/// `WKNavigationActionPolicyAllow`.
const ALLOW: isize = 1;

/// The block that takes the answer, a `WKNavigationActionPolicy`.
type Answer = Block<dyn Fn(isize)>;

type Decide = unsafe extern "C-unwind" fn(&AnyObject, Sel, &AnyObject, &AnyObject, &Answer);

/// wry's own answer, which every WebView of the process shares.
static WRY: OnceLock<Imp> = OnceLock::new();

/// Allows the frames of this WebView's pages. Call it on the main thread, after wry has set its
/// navigation delegate.
pub(crate) fn allow(webview: &WebView) {
    let view = webview.webview();
    // SAFETY: `navigationDelegate` is a WKWebView property that returns an object or nil.
    let delegate: Option<Retained<AnyObject>> = unsafe { msg_send![&*view, navigationDelegate] };
    let Some(delegate) = delegate else {
        return;
    };
    let question = sel!(webView:decidePolicyForNavigationAction:decisionHandler:);
    let Some(method) = delegate.class().instance_method(question) else {
        return;
    };
    WRY.get_or_init(|| {
        // SAFETY: `decide` has the signature of this delegate method, and hands on to the
        // implementation it replaces. Only its pointer type is erased here.
        unsafe { method.set_implementation(std::mem::transmute::<Decide, Imp>(decide)) }
    });
}

unsafe extern "C-unwind" fn decide(
    delegate: &AnyObject,
    question: Sel,
    webview: &AnyObject,
    action: &AnyObject,
    answer: &Answer,
) {
    if loads_in_frame(action) {
        answer.call((ALLOW,));
        return;
    }
    // Set before WebKit can ask anything: both happen on the main thread.
    let Some(wry) = WRY.get() else {
        return;
    };
    // SAFETY: the implementation `allow` replaced, which had this signature.
    unsafe {
        let wry = std::mem::transmute::<Imp, Decide>(*wry);
        wry(delegate, question, webview, action, answer);
    }
}

/// Whether this is a web address for a frame inside the page, and not a file to download.
fn loads_in_frame(action: &AnyObject) -> bool {
    // SAFETY: `action` is a WKNavigationAction, whose properties these are. `targetFrame` is nil
    // for a new window.
    unsafe {
        let frame: Option<Retained<AnyObject>> = msg_send![action, targetFrame];
        let Some(frame) = frame else {
            return false;
        };
        let main: bool = msg_send![&*frame, isMainFrame];
        let download: bool = msg_send![action, shouldPerformDownload];
        if main || download {
            return false;
        }
        let request: Retained<NSURLRequest> = msg_send![action, request];
        request
            .URL()
            .and_then(|url| url.scheme())
            .is_some_and(|scheme: Retained<NSString>| {
                matches!(scheme.to_string().as_str(), "https" | "http")
            })
    }
}
