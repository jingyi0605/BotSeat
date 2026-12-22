use tauri::{AppHandle, Manager, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};

pub const MAIN_WINDOW_LABEL: &str = "main";
pub const REGISTERED_WINDOW_LABELS: &[&str] = &[
    MAIN_WINDOW_LABEL,
    "screenbot",
    "botdock-capsule",
    "botdock-invitation",
    "botdock-composer",
    "host-screen-confirm",
];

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
            "host-screen-confirm",
            "unknown",
        ] {
            let err = ensure_main_window_label(overlay, "auth_store_read").unwrap_err();
            assert_eq!(err.code, "FORBIDDEN_WINDOW");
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
