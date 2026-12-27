//! Lets the main WKWebView render at the display's native refresh rate.
//!
//! WebKit defaults `PreferPageRenderingUpdatesNear60FPSEnabled` to on, which caps
//! page rendering updates (rAF, style/layout-driven CSS transitions, JS-driven
//! scrolling effects) at ~60fps even on 120Hz ProMotion displays. Native AppKit
//! chrome around the webview animates at 120Hz, so the cap makes in-page motion
//! look visibly choppier. Turning the feature off lets WebKit follow the display.

use tauri::WebviewWindow;

#[cfg(target_os = "macos")]
const NEAR_60FPS_FEATURE_KEY: &str = "PreferPageRenderingUpdatesNear60FPSEnabled";

/// Disables WebKit's ~60fps rendering-update preference on `window`'s webview.
/// No-op on non-macOS platforms or when the WebKit feature API is unavailable.
pub fn unlock_native_refresh_rate(window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let result = window.with_webview(|webview| {
            // SAFETY: `inner()` is the live `WKWebView` pointer for this window and
            // `with_webview` runs the closure on the main thread.
            unsafe { disable_near_60fps(webview.inner().cast()) };
        });
        if let Err(err) = result {
            tracing::warn!("Failed to schedule webview refresh-rate unlock: {err}");
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

#[cfg(target_os = "macos")]
unsafe fn disable_near_60fps(webview: *mut objc2::runtime::AnyObject) {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{msg_send, sel};
    use objc2_foundation::{NSArray, NSString};

    let Some(webview) = (unsafe { webview.as_ref() }) else {
        return;
    };
    let Some(prefs_class) = AnyClass::get(c"WKPreferences") else {
        return;
    };
    // SAFETY: Standard WKWebView/WKWebViewConfiguration accessors; the optional
    // private selectors are probed with `respondsToSelector:` before use.
    unsafe {
        let has_features: Bool = msg_send![prefs_class, respondsToSelector: sel!(_features)];
        if !has_features.as_bool() {
            return;
        }
        let configuration: Option<Retained<AnyObject>> = msg_send![webview, configuration];
        let Some(configuration) = configuration else {
            return;
        };
        let prefs: Option<Retained<AnyObject>> = msg_send![&*configuration, preferences];
        let Some(prefs) = prefs else {
            return;
        };
        let can_set: Bool = msg_send![&*prefs, respondsToSelector: sel!(_setEnabled:forFeature:)];
        if !can_set.as_bool() {
            return;
        }
        let features: Option<Retained<NSArray<AnyObject>>> = msg_send![prefs_class, _features];
        let Some(features) = features else {
            return;
        };
        for feature in features.iter() {
            let key: Option<Retained<NSString>> = msg_send![&*feature, key];
            if key.is_some_and(|k| k.to_string() == NEAR_60FPS_FEATURE_KEY) {
                let _: () = msg_send![&*prefs, _setEnabled: Bool::NO, forFeature: &*feature];
                tracing::info!(
                    "Unlocked WKWebView rendering updates to native display refresh rate"
                );
                return;
            }
        }
    }
}
