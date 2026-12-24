//! Shows an iOS app's launch color until its page has drawn something.
//!
//! The launch screen goes as soon as the app has a window, a second or more before the page is
//! there, and the empty WebView under it is white, or black in dark mode. An app that names a color
//! in Dioxus.toml (`[ios] launch_background`) has it in its asset catalog, where the launch screen
//! takes it from; the WebView takes it too, so a start is one color until the page covers it.

use objc2_foundation::ns_string;
use objc2_ui_kit::UIColor;
use wry::{WebView, WebViewExtIOS as _};

/// Puts the launch color behind the page. An app without one keeps WebKit's own background.
pub(crate) fn show_launch_background(webview: &WebView) {
    // The name dx gives the color (`LAUNCH_BACKGROUND` in its `build/apple.rs`).
    let Some(color) = UIColor::colorNamed(ns_string!("LaunchBackground")) else {
        return;
    };
    let webview = webview.webview();
    // An opaque WebView paints its own background over this one.
    webview.setOpaque(false);
    webview.setBackgroundColor(Some(&color));
    if let Some(parent) = webview.superview() {
        parent.setBackgroundColor(Some(&color));
    }
}
