//! Keeps an iOS page above the on-screen keyboard, as Android does.
//!
//! WKWebView leaves the page its full height when the keyboard opens and only lets its scroll view
//! scroll further. WebKit then scrolls the whole page to show the focused field, fixed headers
//! included: the app's header leaves the screen, its content runs behind the clock, and a page laid
//! out at `100dvh` has its lower part under the keyboard.
//!
//! The WebView ends where the keyboard begins instead, so the page is laid out in what is left:
//! `100dvh`, `innerHeight` and `resize` tell the truth, and the safe area at the bottom, which the
//! keyboard covers, is gone. WebKit's own handling is turned off, because it would leave room for
//! the keyboard a second time. [`SCRIPT`] shows the focused field again in the smaller page.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSNotificationName, NSValue};
use objc2_ui_kit::{
    NSValueUIGeometryExtensions as _, UIColor, UICoordinateSpace as _,
    UIKeyboardDidChangeFrameNotification, UIKeyboardFrameEndUserInfoKey,
    UIKeyboardWillChangeFrameNotification, UIKeyboardWillHideNotification,
    UIKeyboardWillShowNotification, UIView,
};
use std::ptr::NonNull;
use wry::{WebView, WebViewExtIOS as _};

/// Scrolls the field being typed in back into view when the page gets shorter.
///
/// `100dvh` follows a few frames after `resize`. Until then the page is taller than the window, so
/// the document would scroll instead of the part of the page the field is in, and scroll back once
/// the page fits. So this waits for a moment, and looks again until the page has settled.
pub(crate) const SCRIPT: &str = r#"
(function () {
    var height = window.innerHeight;
    window.addEventListener("resize", function () {
        var shorter = window.innerHeight < height;
        height = window.innerHeight;
        var field = document.activeElement;
        if (!shorter || !field || !field.matches("input, textarea, select, [contenteditable]")) {
            return;
        }
        var frames = 0;
        requestAnimationFrame(function show() {
            if (document.activeElement !== field) {
                return;
            }
            frames += 1;
            if (frames > 2) {
                field.scrollIntoViewIfNeeded(true);
            }
            if (frames < 20) {
                requestAnimationFrame(show);
            }
        });
    });
})();
"#;

/// Fits the WebView above the keyboard for as long as it is kept.
pub(crate) struct KeyboardObserver {
    observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

impl KeyboardObserver {
    pub(crate) fn new(webview: &WebView) -> Self {
        let center = NSNotificationCenter::defaultCenter();
        let webview = webview.webview();

        // SAFETY: these are UIKit's constants for the names of its notifications.
        let (will_change, will_hide, webkit) = unsafe {
            (
                UIKeyboardWillChangeFrameNotification,
                UIKeyboardWillHideNotification,
                [
                    UIKeyboardWillShowNotification,
                    UIKeyboardWillHideNotification,
                    UIKeyboardWillChangeFrameNotification,
                    UIKeyboardDidChangeFrameNotification,
                ],
            )
        };
        for name in webkit {
            // SAFETY: the WebView is a valid observer, and one that isn't registered is ignored.
            unsafe { center.removeObserver_name_object(&webview, Some(name), None) };
        }

        let view = webview.clone();
        let changed = observe(&center, will_change, move |notification| {
            fit(&view, keyboard_overlap(&view, notification));
        });
        // The frame an iPad's keyboard is put away to can still touch the screen.
        let view = webview.clone();
        let hidden = observe(&center, will_hide, move |_| fit(&view, 0.0));

        Self {
            observers: vec![changed, hidden],
        }
    }
}

impl Drop for KeyboardObserver {
    fn drop(&mut self) {
        let center = NSNotificationCenter::defaultCenter();
        for observer in &self.observers {
            // SAFETY: the center returned this observer when it was added.
            unsafe { center.removeObserver((**observer).as_ref()) };
        }
    }
}

fn observe(
    center: &NSNotificationCenter,
    name: &NSNotificationName,
    handler: impl Fn(&NSNotification) + 'static,
) -> Retained<ProtocolObject<dyn NSObjectProtocol>> {
    let block = RcBlock::new(move |notification: NonNull<NSNotification>| {
        // SAFETY: the center passes a notification that outlives this call.
        handler(unsafe { notification.as_ref() });
    });
    // SAFETY: UIKit posts keyboard notifications on the main thread, and without a queue the block
    // runs there too, where the views it holds belong.
    unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block) }
}

/// How much of the bottom of the window the keyboard will cover. A keyboard floating on an iPad
/// covers nothing the page should make room for.
fn keyboard_overlap(webview: &UIView, notification: &NSNotification) -> f64 {
    let (Some(parent), Some(window)) = (webview.superview(), webview.window()) else {
        return 0.0;
    };
    // SAFETY: the key is a UIKit constant, and its value is documented to be a CGRect.
    let Some(end) = notification.userInfo().and_then(|info| {
        let value = info.objectForKey(unsafe { UIKeyboardFrameEndUserInfoKey })?;
        let value = value.downcast::<NSValue>().ok()?;
        Some(unsafe { value.CGRectValue() })
    }) else {
        return 0.0;
    };
    let keyboard = parent.convertRect_fromCoordinateSpace(end, &window.screen().coordinateSpace());
    overlap(
        parent.bounds().size.height,
        keyboard.origin.y,
        keyboard.size.height,
    )
}

fn overlap(window: f64, top: f64, height: f64) -> f64 {
    let docked = height > 0.0 && top + height >= window - 1.0;
    if docked {
        (window - top).clamp(0.0, window)
    } else {
        0.0
    }
}

/// Ends the WebView `overlap` points above the bottom of the window.
fn fit(webview: &UIView, overlap: f64) {
    let Some(parent) = webview.superview() else {
        return;
    };
    let bounds = parent.bounds();
    let mut frame = webview.frame();
    let height = (bounds.size.height - overlap - frame.origin.y).max(0.0);
    if frame.size.height == height {
        return;
    }
    if overlap > 0.0 {
        // The keyboard takes a moment to rise, and what it hasn't covered yet shows the window.
        // SAFETY: `underPageBackgroundColor` is a WKWebView property, never null (iOS 15).
        let color: Retained<UIColor> =
            unsafe { objc2::msg_send![webview, underPageBackgroundColor] };
        parent.setBackgroundColor(Some(&color));
    }
    frame.size.height = height;
    webview.setFrame(frame);
}

#[cfg(test)]
mod tests {
    use super::overlap;

    #[test]
    fn only_a_docked_keyboard_takes_room() {
        assert_eq!(overlap(932.0, 541.0, 391.0), 391.0);
        // Put away, below the window.
        assert_eq!(overlap(932.0, 932.0, 391.0), 0.0);
        // Hidden with "Prefer Cross-Fade Transitions".
        assert_eq!(overlap(932.0, 0.0, 0.0), 0.0);
        // Floating on an iPad.
        assert_eq!(overlap(1180.0, 600.0, 260.0), 0.0);
        // A window that ends above the keyboard's top.
        assert_eq!(overlap(400.0, 541.0, 391.0), 0.0);
    }
}
