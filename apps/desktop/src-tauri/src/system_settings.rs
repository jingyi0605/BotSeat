//! OS privacy settings deep links and Accessibility trust probing (Spec 012.1 requirements 3–4).
//!
//! - `system_settings_open(pane)` opens an allow-listed privacy pane (microphone, accessibility,
//!   input monitoring) in macOS System Settings or Windows Settings.
//! - `system_accessibility_status` / `system_accessibility_request` report and request the macOS
//!   Accessibility trust BotDock needs to watch drags across apps (the original gates its
//!   global drag detector on `isTrustedAccessibilityClient`). Other platforms need no grant.

use serde::Serialize;

use crate::error::{DesktopError, DesktopResult};

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AccessibilityStatus {
    /// Whether this platform asks for a grant at all.
    pub required: bool,
    pub trusted: bool,
}

/// Resolves the OS URL for an allow-listed settings pane, or `None` when the pane does not exist
/// on this platform.
pub fn settings_url(pane: &str) -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        match pane {
            "microphone" => {
                Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            }
            "accessibility" => Some(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
            ),
            "input-monitoring" => {
                Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent")
            }
            "location" => Some(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_LocationServices",
            ),
            "keyboard" => Some("x-apple.systempreferences:com.apple.Keyboard-Settings.extension"),
            _ => None,
        }
    }
    #[cfg(target_os = "windows")]
    {
        match pane {
            "microphone" => Some("ms-settings:privacy-microphone"),
            "location" => Some("ms-settings:privacy-location"),
            _ => None,
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = pane;
        None
    }
}

fn open_os_url(url: &str) -> DesktopResult<()> {
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let spawned = std::process::Command::new("explorer").arg(url).spawn();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let spawned: std::io::Result<std::process::Child> = {
        let _ = url;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "system settings are not available on this platform",
        ))
    };
    spawned.map(|_| ()).map_err(|e| {
        DesktopError::new(
            "UNAVAILABLE",
            format!("Could not open system settings: {e}"),
        )
    })
}

pub fn accessibility_status() -> AccessibilityStatus {
    #[cfg(target_os = "macos")]
    {
        AccessibilityStatus {
            required: true,
            trusted: crate::botdock::macos_drag::has_accessibility_permission(),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        AccessibilityStatus {
            required: false,
            trusted: true,
        }
    }
}

#[tauri::command]
pub fn system_settings_open(pane: String) -> DesktopResult<()> {
    let url = settings_url(pane.trim()).ok_or_else(|| {
        DesktopError::invalid_input(format!("Unsupported system settings pane: {pane}"))
    })?;
    open_os_url(url)
}

#[tauri::command]
pub fn system_accessibility_status() -> AccessibilityStatus {
    accessibility_status()
}

/// Shows the macOS Accessibility trust prompt and opens the Accessibility pane when not yet
/// trusted. BotDock's drag monitor polls trust, so a later grant takes effect without restart.
#[tauri::command]
pub fn system_accessibility_request() -> AccessibilityStatus {
    #[cfg(target_os = "macos")]
    {
        let snapshot =
            crate::host_screen::DesktopHostScreenPlatform::request_permission_sync("accessibility");
        AccessibilityStatus {
            required: true,
            trusted: snapshot.accessibility,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        accessibility_status()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_allow_listed_panes_resolve() {
        assert!(settings_url("../../etc").is_none());
        assert!(settings_url("").is_none());
        #[cfg(target_os = "macos")]
        {
            assert!(
                settings_url("microphone")
                    .unwrap()
                    .ends_with("Privacy_Microphone")
            );
            assert!(
                settings_url("accessibility")
                    .unwrap()
                    .ends_with("Privacy_Accessibility")
            );
        }
        #[cfg(target_os = "windows")]
        assert_eq!(
            settings_url("microphone"),
            Some("ms-settings:privacy-microphone")
        );
    }

    #[test]
    fn non_macos_needs_no_accessibility_grant() {
        let status = accessibility_status();
        if cfg!(target_os = "macos") {
            assert!(status.required);
        } else {
            assert_eq!(
                status,
                AccessibilityStatus {
                    required: false,
                    trusted: true
                }
            );
        }
    }
}
