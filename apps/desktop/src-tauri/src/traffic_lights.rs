//! Keeps the macOS traffic lights at the configured `trafficLightPosition`.
//!
//! tao and wry apply the inset only from their views' `drawRect:`, which a layer-backed
//! WKWebView covering the window rarely triggers. AppKit, meanwhile, re-lays out the title bar
//! at its stock size on its own: for example when macOS shows or removes the purple "window is
//! being shared" capsule during a screen capture, it shrinks the title bar container back to
//! 32pt and moves the buttons to x = 9, without any frame-change notification and often
//! without a following event. The lights then stayed out of line with the sidebar toolbar.
//! A run-loop observer re-checks the layout at the end of each main run-loop pass, right
//! before Core Animation commits, and restores it when AppKit moved it.

use tauri::WebviewWindow;

/// Pins `window`'s traffic lights at `(x, y)` (logical points, same meaning as Tauri's
/// `trafficLightPosition`). No-op on non-macOS platforms.
pub fn keep_traffic_lights_inset(window: &WebviewWindow, x: f64, y: f64) {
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
            macos::observe(ns_window, x, y);
        });
        if let Err(err) = result {
            tracing::warn!("Failed to schedule traffic light inset: {err}");
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (window, x, y);
}

#[cfg(target_os = "macos")]
mod macos {
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSView, NSWindow, NSWindowButton, NSWindowStyleMask};
    use objc2_core_foundation::{
        CFRunLoop, CFRunLoopActivity, CFRunLoopObserver, kCFRunLoopCommonModes,
    };
    use objc2_foundation::NSPoint;

    const BUTTONS: [NSWindowButton; 3] = [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ];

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
    /// spans `button height + y` from the top of the window.
    fn apply_container(window: &NSWindow, y: f64) {
        let (Some(close), Some(container)) = (
            window.standardWindowButton(NSWindowButton::CloseButton),
            button_container(window),
        ) else {
            return;
        };
        let height = close.frame().size.height + y;
        let origin_y = window.frame().size.height - height;
        let mut frame = container.frame();
        if (frame.size.height - height).abs() > 0.5 || (frame.origin.y - origin_y).abs() > 0.5 {
            frame.size.height = height;
            frame.origin.y = origin_y;
            container.setFrame(frame);
        }
    }

    fn button_origins(window: &NSWindow) -> Option<[NSPoint; 3]> {
        let mut origins = [NSPoint::new(0.0, 0.0); 3];
        for (slot, kind) in origins.iter_mut().zip(BUTTONS) {
            *slot = window.standardWindowButton(kind)?.frame().origin;
        }
        Some(origins)
    }

    pub(super) fn observe(window: Retained<NSWindow>, x: f64, y: f64) {
        // tao has already inset the lights while building the window. Remember where they
        // ended up (x from the config, y from AppKit's layout in the enlarged title bar).
        apply_container(&window, y);
        let Some(mut wanted) = button_origins(&window) else {
            return;
        };
        let spacing = wanted[1].x - wanted[0].x;
        for (i, origin) in wanted.iter_mut().enumerate() {
            origin.x = x + i as f64 * spacing;
        }

        let block = RcBlock::new(move |_: *mut CFRunLoopObserver, _: CFRunLoopActivity| {
            // Full screen hosts the buttons in its own title bar; leave that layout alone.
            if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
                return;
            }
            apply_container(&window, y);
            for (kind, origin) in BUTTONS.into_iter().zip(wanted) {
                let Some(button) = window.standardWindowButton(kind) else {
                    continue;
                };
                let current = button.frame().origin;
                if (current.x - origin.x).abs() > 0.5 || (current.y - origin.y).abs() > 0.5 {
                    button.setFrameOrigin(origin);
                }
            }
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
        // The run loop retains the observer; the main window lives for the whole session.
    }
}
