//! Keeps the macOS traffic lights centered on the desktop title bar row.
//!
//! tao and wry apply `trafficLightPosition` only from `drawRect:` by resizing
//! `NSTitlebarContainerView` to `button_height + y` and setting each button's `origin.x`,
//! leaving `origin.y` to AppKit's stock titlebar layout. That produces different vertical
//! centers across macOS SDKs (e.g. 26pt on macOS 15 SDK vs 22pt on macOS 26 SDK for the
//! same `y = 24`) and drifts whenever AppKit resets the titlebar (such as window resizes
//! or the purple "window is being shared" capsule during screen capture). A run-loop
//! observer re-checks the layout at the end of each main run-loop pass, right before Core
//! Animation commits, and pins each button's vertical center to `center_y` points below
//! the top edge of the window.

use tauri::{AppHandle, WebviewWindow};

/// Vertical center (in logical points from the top edge of the window) of the macOS
/// desktop titlebar controls. Matches `--bs-titlebar-center: 22px` in
/// `apps/desktop/src/styles/tokens.css`.
pub const MACOS_TITLEBAR_CENTER_Y: f64 = 22.0;

/// Pins `window`'s traffic lights horizontally at `x` (logical points, same meaning as
/// Tauri's `trafficLightPosition.x`), keeps the titlebar container tall enough for `y`
/// and `center_y`, and centers the buttons vertically at `center_y` points below the top
/// edge of the window. No-op on non-macOS platforms.
pub fn keep_traffic_lights_inset(window: &WebviewWindow, x: f64, y: f64, center_y: f64) {
    #[cfg(target_os = "macos")]
    {
        let win = window.clone();
        let result = window.run_on_main_thread(move || {
            let Ok(ptr) = win.ns_window() else {
                return;
            };
            // SAFETY: Tauri returns a valid `NSWindow` pointer and this closure runs on the
            // main thread; retaining it keeps the observer's reference valid.
            let Some(ns_window) =
                (unsafe { objc2::rc::Retained::retain(ptr.cast::<objc2_app_kit::NSWindow>()) })
            else {
                return;
            };
            let label = win.label().to_string();
            macos::observe(label, ns_window, x, y, center_y);
        });
        if let Err(err) = result {
            tracing::warn!("Failed to schedule traffic light inset: {err}");
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (window, x, y, center_y);
}

/// Invalidates and removes the traffic-light run-loop observer for a closed window on the macOS
/// main thread (safely outside the observer callback itself). No-op on non-macOS platforms.
pub fn release_traffic_lights_inset(app: &AppHandle, label: &str) {
    #[cfg(target_os = "macos")]
    {
        let label = label.to_string();
        let _ = app.run_on_main_thread(move || {
            macos::remove_observer(&label);
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, label);
}

/// Computes the titlebar container height matching tao's `close.height + y`, while
/// ensuring enough vertical room so buttons centered at `center_y` are never clipped.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn target_container_height(close_height: f64, y: f64, center_y: f64) -> f64 {
    let min_height = center_y + close_height / 2.0 + 4.0;
    (close_height + y).max(min_height)
}

/// Computes the window-space `(bottom_y, top_y)` span of a button of height
/// `button_height` whose vertical center sits `center_y` points below the top edge of a
/// window of height `window_height` (AppKit window coordinates have `y = 0` at bottom).
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn window_y_span_for_center(window_height: f64, center_y: f64, button_height: f64) -> (f64, f64) {
    let half = button_height / 2.0;
    let bottom_y = window_height - (center_y + half);
    let top_y = window_height - (center_y - half);
    (bottom_y, top_y)
}

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use block2::RcBlock;
    use objc2::rc::{Retained, Weak};
    use objc2_app_kit::{NSView, NSWindow, NSWindowButton, NSWindowStyleMask};
    use objc2_core_foundation::{
        CFRetained, CFRunLoop, CFRunLoopActivity, CFRunLoopObserver, kCFRunLoopCommonModes,
    };
    use objc2_foundation::NSPoint;

    use super::{target_container_height, window_y_span_for_center};

    thread_local! {
        static OBSERVERS: RefCell<HashMap<String, CFRetained<CFRunLoopObserver>>> =
            RefCell::new(HashMap::new());
    }

    const BUTTONS: [NSWindowButton; 3] = [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ];

    const FALLBACK_BUTTON_SPACING: f64 = 20.0;

    /// After AppKit's display observer (1_999_000) and before the Core Animation commit
    /// (2_000_000), so a corrected layout lands in the same frame.
    const OBSERVER_ORDER: isize = 1_999_500;

    /// The title bar container that holds the standard window buttons.
    fn button_container(window: &NSWindow) -> Option<Retained<NSView>> {
        let close = window.standardWindowButton(NSWindowButton::CloseButton)?;
        // SAFETY: plain view-hierarchy reads on the main thread.
        unsafe { close.superview().and_then(|v| v.superview()) }
    }

    /// Same container geometry as tao's `inset_traffic_lights`: the title bar container
    /// spans `button height + y` (or enough to cover `center_y`) from the top of the window.
    fn apply_container(window: &NSWindow, y: f64, center_y: f64) {
        let (Some(close), Some(container)) = (
            window.standardWindowButton(NSWindowButton::CloseButton),
            button_container(window),
        ) else {
            return;
        };
        let height = target_container_height(close.frame().size.height, y, center_y);
        let origin_y = window.frame().size.height - height;
        let mut frame = container.frame();
        if (frame.size.height - height).abs() > 0.25 || (frame.origin.y - origin_y).abs() > 0.25 {
            frame.size.height = height;
            frame.origin.y = origin_y;
            container.setFrame(frame);
        }
    }

    fn detect_spacing(window: &NSWindow) -> f64 {
        let (Some(close), Some(mini)) = (
            window.standardWindowButton(NSWindowButton::CloseButton),
            window.standardWindowButton(NSWindowButton::MiniaturizeButton),
        ) else {
            return FALLBACK_BUTTON_SPACING;
        };
        let delta = mini.frame().origin.x - close.frame().origin.x;
        if delta > 1.0 {
            delta
        } else {
            FALLBACK_BUTTON_SPACING
        }
    }

    /// Places each traffic light at `(x + i * spacing)` horizontally and vertically centered
    /// at `center_y` points below the top edge of `window`, converting directly from window
    /// coordinates into each button's superview so macOS SDK differences and flipped views
    /// never shift the controls off the titlebar centerline.
    fn apply_buttons(window: &NSWindow, x: f64, spacing: f64, center_y: f64) {
        let window_height = window.frame().size.height;
        for (i, kind) in BUTTONS.into_iter().enumerate() {
            let Some(button) = window.standardWindowButton(kind) else {
                continue;
            };
            // SAFETY: plain view-hierarchy read on the main thread.
            let Some(superview) = (unsafe { button.superview() }) else {
                continue;
            };
            let current = button.frame();
            let target_x = x + i as f64 * spacing;
            let (win_bottom_y, win_top_y) =
                window_y_span_for_center(window_height, center_y, current.size.height);
            let p_bottom =
                superview.convertPoint_fromView(NSPoint::new(target_x, win_bottom_y), None);
            let p_top = superview.convertPoint_fromView(NSPoint::new(target_x, win_top_y), None);
            let target = NSPoint::new(p_bottom.x, p_bottom.y.min(p_top.y));
            if (current.origin.x - target.x).abs() > 0.25
                || (current.origin.y - target.y).abs() > 0.25
            {
                button.setFrameOrigin(target);
            }
        }
    }

    pub(super) fn remove_observer(label: &str) {
        let removed = OBSERVERS.with(|map| map.borrow_mut().remove(label));
        if let Some(observer) = removed {
            observer.invalidate();
        }
    }

    pub(super) fn observe(
        label: String,
        window: Retained<NSWindow>,
        x: f64,
        y: f64,
        center_y: f64,
    ) {
        remove_observer(&label);

        let spacing = detect_spacing(&window);
        apply_container(&window, y, center_y);
        apply_buttons(&window, x, spacing, center_y);
        let weak_window = Weak::from_retained(&window);

        let block = RcBlock::new(move |_: *mut CFRunLoopObserver, _: CFRunLoopActivity| {
            let Some(window) = weak_window.load() else {
                return;
            };
            // Full screen hosts the buttons in its own title bar; leave that layout alone.
            if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
                return;
            }
            apply_container(&window, y, center_y);
            apply_buttons(&window, x, spacing, center_y);
        });
        // SAFETY: the observer is added to the main run loop and its block only runs there.
        let observer = unsafe {
            CFRunLoopObserver::with_handler(
                None,
                CFRunLoopActivity::BeforeWaiting.0,
                true,
                OBSERVER_ORDER,
                Some(&block),
            )
        };
        let (Some(observer), Some(run_loop)) = (observer, CFRunLoop::main()) else {
            return;
        };
        // SAFETY: reading an immutable CoreFoundation constant.
        let modes = unsafe { kCFRunLoopCommonModes };
        run_loop.add_observer(Some(&observer), modes);
        OBSERVERS.with(|map| {
            map.borrow_mut().insert(label, observer);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{MACOS_TITLEBAR_CENTER_Y, target_container_height, window_y_span_for_center};

    #[test]
    fn centers_traffic_lights_on_22pt_for_both_macos_15_and_26_button_heights() {
        let window_h = 840.0;
        // macOS 26 SDK: 14pt button, 38pt container
        let container_26 = target_container_height(14.0, 24.0, MACOS_TITLEBAR_CENTER_Y);
        assert_eq!(container_26, 38.0);
        let (bottom_26, top_26) = window_y_span_for_center(window_h, MACOS_TITLEBAR_CENTER_Y, 14.0);
        // Non-flipped titlebar view origin at window_h - container_26 = 802.0
        let local_y_26 = bottom_26 - (window_h - container_26);
        assert_eq!(local_y_26, 9.0);
        assert_eq!(window_h - (bottom_26 + top_26) / 2.0, 22.0);

        // macOS 15 SDK / compat mode: 16pt button, 40pt container
        let container_15 = target_container_height(16.0, 24.0, MACOS_TITLEBAR_CENTER_Y);
        assert_eq!(container_15, 40.0);
        let (bottom_15, top_15) = window_y_span_for_center(window_h, MACOS_TITLEBAR_CENTER_Y, 16.0);
        // Non-flipped titlebar view origin at window_h - container_15 = 800.0
        let local_y_15 = bottom_15 - (window_h - container_15);
        assert_eq!(local_y_15, 10.0);
        assert_eq!(window_h - (bottom_15 + top_15) / 2.0, 22.0);
    }

    #[test]
    fn container_height_never_clips_buttons_when_y_is_small() {
        assert_eq!(
            target_container_height(16.0, 8.0, MACOS_TITLEBAR_CENTER_Y),
            34.0
        );
    }
}
