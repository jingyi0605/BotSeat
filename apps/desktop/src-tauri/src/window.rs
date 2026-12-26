use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, Monitor, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};

pub const MAIN_WINDOW_LABEL: &str = "main";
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

pub fn is_registered_window_label(label: &str) -> bool {
    REGISTERED_WINDOW_LABELS.contains(&label)
}

pub fn is_overlay_window_label(label: &str) -> bool {
    label != MAIN_WINDOW_LABEL && is_registered_window_label(label)
}

/// Restores and focuses the existing `main` window (used by single-instance activation).
pub fn focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = window.unminimize();
        let _ = window.show();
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

/// Configures an overlay window on macOS as a genuine non-activating `NSPanel` visible across
/// all Spaces and full-screen apps so clicking never pulls the `main` window to front.
/// Strictly dispatches all AppKit mutations onto the macOS main thread (`run_on_main_thread`).
pub fn configure_overlay_panel_window(window: &WebviewWindow, focusable: bool) {
    let _ = window.set_always_on_top(true);
    let _ = window.set_visible_on_all_workspaces(true);
    let _ = window.set_skip_taskbar(true);
    let _ = window.set_focusable(focusable);

    #[cfg(target_os = "macos")]
    {
        let win_clone = window.clone();
        let _ = window.run_on_main_thread(move || {
            use objc2::ffi::object_setClass;
            use objc2::msg_send;
            use objc2::runtime::{AnyClass, AnyObject};

            if let Ok(raw) = win_clone.ns_window() {
                let ns_win = raw as *mut AnyObject;
                if !ns_win.is_null() {
                    unsafe {
                        // Promote to genuine NSPanel so NSWindowStyleMaskNonactivatingPanel takes effect.
                        // A borderless NSPanel refuses to become the key window, so a focusable one
                        // (text input, selection, buttons) uses a subclass that accepts key status.
                        let panel_cls = if focusable {
                            keyable_panel_class()
                        } else {
                            AnyClass::get(c"NSPanel")
                        };
                        if let Some(panel_cls) = panel_cls {
                            let _ = object_setClass(ns_win, panel_cls as *const AnyClass);
                        }
                        // NSWindowCollectionBehaviorCanJoinAllSpaces (1<<0) |
                        // NSWindowCollectionBehaviorStationary (1<<4) |
                        // NSWindowCollectionBehaviorFullScreenAuxiliary (1<<8)
                        let behavior: usize = (1 << 0) | (1 << 4) | (1 << 8);
                        let _: () = msg_send![ns_win, setCollectionBehavior: behavior];
                        let level: isize = 3; // NSFloatingWindowLevel
                        let _: () = msg_send![ns_win, setLevel: level];
                        let _: () = msg_send![ns_win, setHidesOnDeactivate: false];
                        let _: () = msg_send![ns_win, setFloatingPanel: true];
                        let _: () = msg_send![ns_win, setBecomesKeyOnlyIfNeeded: !focusable];
                        let mask: usize = msg_send![ns_win, styleMask];
                        let non_activating: usize = mask | (1 << 7); // NSWindowStyleMaskNonactivatingPanel
                        let _: () = msg_send![ns_win, setStyleMask: non_activating];
                    }
                }
            }
        });
    }
}

/// `NSPanel` subclass whose windows can become key even when borderless, so a floating panel can
/// take keyboard focus without activating the app.
#[cfg(target_os = "macos")]
fn keyable_panel_class() -> Option<&'static objc2::runtime::AnyClass> {
    use std::sync::OnceLock;

    use objc2::runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel};
    use objc2::sel;

    static CLASS: OnceLock<Option<&'static AnyClass>> = OnceLock::new();
    *CLASS.get_or_init(|| {
        extern "C" fn yes(_this: &AnyObject, _cmd: Sel) -> Bool {
            Bool::YES
        }
        let superclass = AnyClass::get(c"NSPanel")?;
        let mut builder = ClassBuilder::new(c"BotSeatKeyablePanel", superclass)?;
        unsafe {
            builder.add_method(sel!(canBecomeKeyWindow), yes as extern "C" fn(_, _) -> Bool);
        }
        Some(builder.register())
    })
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
        assert!(is_overlay_window_label("screenbot"));
        assert!(is_overlay_window_label("botdock-capsule"));
        assert!(!is_registered_window_label("rogue-window"));
    }
}
