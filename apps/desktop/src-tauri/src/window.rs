use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Monitor, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};

pub const MAIN_WINDOW_LABEL: &str = "main";
pub const BOT_SCREEN_WINDOW_PREFIX: &str = "bot-screen-";
pub const SCREENBOT_WINDOW_LABEL: &str = "screenbot";
pub const BOTDOCK_CAPSULE_LABEL: &str = "botdock-capsule";
pub const BOTDOCK_INVITATION_LABEL: &str = "botdock-invitation";
pub const BOTDOCK_COMPOSER_LABEL: &str = "botdock-composer";
pub const HOST_SCREEN_OVERLAY_LABEL: &str = "host-screen-overlay";
pub const HOST_SCREEN_BORDER_LABEL: &str = "host-screen-border";
pub const HOST_SCREEN_CONFIRM_LABEL: &str = "host-screen-confirm";

pub const REGISTERED_WINDOW_LABELS: &[&str] = &[
    MAIN_WINDOW_LABEL,
    SCREENBOT_WINDOW_LABEL,
    BOTDOCK_CAPSULE_LABEL,
    BOTDOCK_INVITATION_LABEL,
    BOTDOCK_COMPOSER_LABEL,
    HOST_SCREEN_OVERLAY_LABEL,
    HOST_SCREEN_BORDER_LABEL,
    HOST_SCREEN_CONFIRM_LABEL,
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DisplayRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy)]
pub struct ResolvedMonitor {
    pub bounds: DisplayRect,
    pub work_area: DisplayRect,
    pub scale_factor: f64,
}

/// Verifies that the caller belongs to the privileged `main` window.
/// Overlay windows (`screenbot`, `botdock-*`, `host-screen-confirm`) must never
/// access session credentials, preferences mutations, or local deploy writes.
pub fn ensure_main_window(window: &WebviewWindow, command: &str) -> DesktopResult<()> {
    ensure_main_window_label(window.label(), command)
}

pub fn ensure_main_window_label(label: &str, command: &str) -> DesktopResult<()> {
    if label == MAIN_WINDOW_LABEL {
        Ok(())
    } else {
        Err(DesktopError::forbidden_window(label, command))
    }
}

/// Verifies that the caller matches one of the explicitly allowed window labels.
pub fn ensure_window_in(
    window: &WebviewWindow,
    allowed: &[&str],
    command: &str,
) -> DesktopResult<()> {
    ensure_window_label_in(window.label(), allowed, command)
}

pub fn ensure_window_label_in(label: &str, allowed: &[&str], command: &str) -> DesktopResult<()> {
    if allowed.contains(&label) {
        Ok(())
    } else {
        Err(DesktopError::forbidden_window(label, command))
    }
}

pub fn is_bot_screen_window_label(label: &str) -> bool {
    label.starts_with(BOT_SCREEN_WINDOW_PREFIX) && label.len() > BOT_SCREEN_WINDOW_PREFIX.len()
}

pub fn ensure_bot_screen_window(window: &WebviewWindow, command: &str) -> DesktopResult<()> {
    if is_bot_screen_window_label(window.label()) {
        Ok(())
    } else {
        Err(DesktopError::forbidden_window(window.label(), command))
    }
}

pub fn is_registered_window_label(label: &str) -> bool {
    REGISTERED_WINDOW_LABELS.contains(&label)
}

pub fn is_overlay_window_label(label: &str) -> bool {
    label != MAIN_WINDOW_LABEL && is_registered_window_label(label)
}

/// Restore the same webview for Dock, tray, and single-instance activation.
pub fn focus_main_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    if app
        .try_state::<crate::tray::TrayController>()
        .is_some_and(|ctrl| ctrl.is_quitting())
    {
        return;
    }
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        #[cfg(target_os = "macos")]
        let _ = app.show();
        let _ = window.unminimize();
        let _ = window.show();
        crate::window_state::apply_pending_maximize_if_needed(app, &window);
        let _ = window.set_focus();
    }
}

fn monitor_to_resolved(m: &Monitor) -> ResolvedMonitor {
    let scale = m.scale_factor().max(0.5);
    let pos = m.position();
    let size = m.size();
    let wa = m.work_area();
    ResolvedMonitor {
        bounds: DisplayRect {
            x: (pos.x as f64 / scale).round() as i32,
            y: (pos.y as f64 / scale).round() as i32,
            width: (size.width as f64 / scale).round() as i32,
            height: (size.height as f64 / scale).round() as i32,
        },
        work_area: DisplayRect {
            x: (wa.position.x as f64 / scale).round() as i32,
            y: (wa.position.y as f64 / scale).round() as i32,
            width: (wa.size.width as f64 / scale).round() as i32,
            height: (wa.size.height as f64 / scale).round() as i32,
        },
        scale_factor: scale,
    }
}

/// Queries all active displays and primary display logical `work_area`s from the OS via Tauri.
pub fn query_monitor_work_areas(app: &AppHandle) -> (Vec<DisplayRect>, DisplayRect) {
    let monitors = app.available_monitors().unwrap_or_default();
    let work_areas: Vec<DisplayRect> = monitors
        .iter()
        .map(|m| monitor_to_resolved(m).work_area)
        .collect();

    let primary = app
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| monitor_to_resolved(&m).work_area)
        .or_else(|| work_areas.first().copied())
        .unwrap_or(DisplayRect {
            x: 0,
            y: 0,
            width: 1440,
            height: 900,
        });

    if work_areas.is_empty() {
        (vec![primary], primary)
    } else {
        (work_areas, primary)
    }
}

/// Resolves the monitor currently containing the OS pointer (falling back to primary monitor).
pub fn resolve_cursor_monitor(app: &AppHandle) -> DesktopResult<ResolvedMonitor> {
    if let Ok(cursor) = app.cursor_position() {
        if let Ok(Some(mon)) = app.monitor_from_point(cursor.x, cursor.y) {
            return Ok(monitor_to_resolved(&mon));
        }
    }
    if let Ok(Some(primary)) = app.primary_monitor() {
        return Ok(monitor_to_resolved(&primary));
    }
    if let Ok(monitors) = app.available_monitors() {
        if let Some(first) = monitors.first() {
            return Ok(monitor_to_resolved(first));
        }
    }
    Err(DesktopError::internal("No active display monitor detected"))
}

#[cfg(target_os = "macos")]
fn run_on_main_thread_sync(window: &WebviewWindow, f: impl FnOnce(WebviewWindow) + Send + 'static) {
    if objc2::MainThreadMarker::new().is_some() {
        f(window.clone());
    } else {
        let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
        let win_clone = window.clone();
        if window
            .run_on_main_thread(move || {
                f(win_clone);
                let _ = tx.send(());
            })
            .is_ok()
        {
            let _ = rx.recv();
        }
    }
}

/// Configures an overlay window as a floating, non-activating panel visible across all Spaces and
/// full-screen apps so clicking never pulls the `main` window to front. On macOS the window must
/// have been created through [`crate::overlay_panel::build_overlay_panel_window`] so it is a real
/// `NSPanel`; its class is never changed here (swapping the class of a live window breaks KVO and
/// aborts the app when the window is destroyed). Keyboard focus follows Tao's `focusable` flag.
/// Strictly dispatches all AppKit mutations synchronously onto the macOS main thread so the panel
/// flags are guaranteed to be active before any subsequent show/focus call.
pub fn configure_overlay_panel_window(window: &WebviewWindow, focusable: bool) {
    let _ = window.set_always_on_top(true);
    let _ = window.set_visible_on_all_workspaces(true);
    let _ = window.set_skip_taskbar(true);
    let _ = window.set_focusable(focusable);

    #[cfg(target_os = "macos")]
    {
        run_on_main_thread_sync(window, move |win_clone| {
            use objc2::msg_send;
            use objc2::runtime::AnyObject;

            let Ok(raw) = win_clone.ns_window() else {
                return;
            };
            let ns_win = raw as *mut AnyObject;
            if ns_win.is_null() {
                return;
            }
            unsafe {
                // NSWindowCollectionBehaviorCanJoinAllSpaces (1<<0) |
                // NSWindowCollectionBehaviorStationary (1<<4) |
                // NSWindowCollectionBehaviorIgnoresCycle (1<<6) |
                // NSWindowCollectionBehaviorFullScreenAuxiliary (1<<8)
                let behavior: usize = (1 << 0) | (1 << 4) | (1 << 6) | (1 << 8);
                let _: () = msg_send![ns_win, setCollectionBehavior: behavior];
                let level: isize = 3; // NSFloatingWindowLevel
                let _: () = msg_send![ns_win, setLevel: level];
                let _: () = msg_send![ns_win, setHidesOnDeactivate: false];
            }
            if !crate::overlay_panel::is_native_panel(ns_win) {
                tracing::warn!(
                    label = win_clone.label(),
                    "Overlay window is not an NSPanel; it stays a regular floating window"
                );
                return;
            }
            unsafe {
                let _: () = msg_send![ns_win, setFloatingPanel: true];
                let _: () = msg_send![ns_win, setBecomesKeyOnlyIfNeeded: !focusable];
                let mask: usize = msg_send![ns_win, styleMask];
                let non_activating: usize = mask | (1 << 7); // NSWindowStyleMaskNonactivatingPanel
                let _: () = msg_send![ns_win, setStyleMask: non_activating];
            }
        });
    }
}

/// Shows a floating overlay panel without activating the application or stealing keyboard focus.
/// On macOS this uses `orderFrontRegardless` (mirroring Electron's `showInactive()`), so the panel
/// appears over any Space or full-screen app without switching back to the main window's Space.
pub fn show_overlay_panel_inactive(window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        run_on_main_thread_sync(window, |win_clone| {
            use objc2::msg_send;
            use objc2::runtime::AnyObject;

            let Ok(raw) = win_clone.ns_window() else {
                return;
            };
            let ns_win = raw as *mut AnyObject;
            if ns_win.is_null() {
                return;
            }
            unsafe {
                let _: () = msg_send![ns_win, orderFrontRegardless];
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window.show();
    }
}

/// Shows a focusable non-activating overlay panel on the current Space (including over full-screen
/// apps) and makes it key for keyboard input **without** activating the owning application.
///
/// Unlike `window.set_focus()` in Tao (which calls `[NSApp activateIgnoringOtherApps: YES]` and
/// forces macOS to switch back to the main window's Space), calling `orderFrontRegardless` +
/// `makeKeyAndOrderFront:nil` on a `BotSeatTaoPanel` with `NSWindowStyleMaskNonactivatingPanel`
/// delivers immediate keyboard input right over whatever window or full-screen app the user is in.
pub fn show_and_focus_overlay_panel(window: &WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let win_for_wv = window.clone();
        run_on_main_thread_sync(window, |win_clone| {
            use objc2::msg_send;
            use objc2::runtime::AnyObject;

            let Ok(raw) = win_clone.ns_window() else {
                return;
            };
            let ns_win = raw as *mut AnyObject;
            if ns_win.is_null() {
                return;
            }
            unsafe {
                let _: () = msg_send![ns_win, orderFrontRegardless];
                let _: () = msg_send![ns_win, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
            }
        });
        let _ = window.with_webview(move |webview| {
            use objc2::msg_send;
            use objc2::runtime::AnyObject;

            let Ok(raw) = win_for_wv.ns_window() else {
                return;
            };
            let ns_win = raw as *mut AnyObject;
            let wk = webview.inner() as *mut AnyObject;
            if !ns_win.is_null() && !wk.is_null() {
                unsafe {
                    let _: bool = msg_send![ns_win, makeFirstResponder: wk];
                }
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Marks an overlay or confirmation window as capture-proof so screenshots sent to models
/// never include the control border, status pill, or confirmation dialog (`FP-090`):
/// - macOS: `NSWindowSharingNone` (`setSharingType: 0`)
/// - Windows: `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` (`0x00000011`)
pub fn set_window_capture_excluded(window: &WebviewWindow, excluded: bool) {
    let _ = window.set_content_protected(excluded);

    #[cfg(target_os = "macos")]
    {
        let win_clone = window.clone();
        let _ = window.run_on_main_thread(move || {
            use objc2::msg_send;
            use objc2::runtime::AnyObject;

            if let Ok(raw) = win_clone.ns_window() {
                let ns_win = raw as *mut AnyObject;
                if !ns_win.is_null() {
                    unsafe {
                        // NSWindowSharingNone = 0, NSWindowSharingReadOnly = 1
                        let sharing_type: usize = if excluded { 0 } else { 1 };
                        let _: () = msg_send![ns_win, setSharingType: sharing_type];
                    }
                }
            }
        });
    }

    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, WINDOW_DISPLAY_AFFINITY,
        };
        const WDA_NONE: u32 = 0x0000_0000;
        const WDA_EXCLUDEFROMCAPTURE: u32 = 0x0000_0011;

        if let Ok(raw) = window.hwnd() {
            let hwnd = HWND(raw.0 as *mut _);
            let affinity = WINDOW_DISPLAY_AFFINITY(if excluded {
                WDA_EXCLUDEFROMCAPTURE
            } else {
                WDA_NONE
            });
            unsafe {
                let _ = SetWindowDisplayAffinity(hwnd, affinity);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_main_window_passes_privileged_check() {
        assert!(ensure_main_window_label("main", "auth_store_read").is_ok());

        for overlay in [
            "screenbot",
            "botdock-capsule",
            "botdock-invitation",
            "botdock-composer",
            "host-screen-overlay",
            "host-screen-border",
            "host-screen-confirm",
            "unknown",
        ] {
            let err = ensure_main_window_label(overlay, "auth_store_read").unwrap_err();
            assert_eq!(err.code, "FORBIDDEN_WINDOW");
            let hb_err = ensure_main_window_label(overlay, "host_bridge_configure").unwrap_err();
            assert_eq!(hb_err.code, "FORBIDDEN_WINDOW");
        }
    }

    #[test]
    fn distinguishes_registered_and_overlay_labels() {
        assert!(is_registered_window_label("main"));
        assert!(!is_overlay_window_label("main"));
        assert!(is_bot_screen_window_label("bot-screen-abc123"));
        assert!(!is_registered_window_label("bot-screen-abc123"));
        assert!(!is_overlay_window_label("bot-screen-abc123"));
        assert!(!is_bot_screen_window_label("bot-screen-"));
        assert!(is_overlay_window_label("screenbot"));
        assert!(is_overlay_window_label("botdock-capsule"));
        assert!(!is_registered_window_label("rogue-window"));
    }
}
