//! OS privacy settings deep links, microphone authorization and Accessibility trust probing.
//!
//! - `system_settings_open(pane)` opens an allow-listed privacy pane (microphone, accessibility,
//!   input monitoring) in macOS System Settings or Windows Settings.
//! - `system_accessibility_status` / `system_accessibility_request` report and request the macOS
//!   Accessibility trust BotDock needs to watch drags across apps (the original gates its
//!   global drag detector on `isTrustedAccessibilityClient`). Other platforms need no grant.

use serde::Serialize;
#[cfg(target_os = "macos")]
use tauri::Manager;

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

#[cfg(target_os = "macos")]
#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: &'static objc2_foundation::NSString;
}

#[cfg(target_os = "macos")]
fn microphone_status() -> &'static str {
    use objc2::{class, msg_send};

    // AVAuthorizationStatus is an NSInteger. Restricted and denied both prevent capture.
    let status: isize = unsafe {
        msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: AVMediaTypeAudio]
    };
    match status {
        0 => "prompt",
        1 | 2 => "denied",
        3 => "granted",
        _ => "unknown",
    }
}

/// Only an explicit request may show the macOS privacy dialog.
#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn system_microphone_permission(request: bool) -> DesktopResult<&'static str> {
    use block2::RcBlock;
    use objc2::{class, msg_send, runtime::Bool};

    let status = microphone_status();
    if !request || status != "prompt" {
        return Ok(status);
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    {
        let callback = RcBlock::new(move |granted: Bool| {
            let _ = tx.try_send(granted.as_bool());
        });
        // AVFoundation copies the block and calls it on an arbitrary queue.
        unsafe {
            let _: () = msg_send![class!(AVCaptureDevice),
                requestAccessForMediaType: AVMediaTypeAudio,
                completionHandler: &*callback
            ];
        }
    }
    match rx.recv().await {
        Some(true) => Ok("granted"),
        Some(false) => Ok("denied"),
        None => Err(DesktopError::internal(
            "Microphone authorization interrupted",
        )),
    }
}

/// Shows the macOS Accessibility trust prompt and opens the Accessibility pane when not yet
/// trusted. BotDock's drag monitor polls trust, so a later grant takes effect without restart.
#[tauri::command]
pub fn system_accessibility_request(app: tauri::AppHandle) -> AccessibilityStatus {
    #[cfg(target_os = "macos")]
    {
        let snapshot =
            crate::host_screen::DesktopHostScreenPlatform::request_permission_sync("accessibility");
        if let Some(mgr) = app.try_state::<crate::host_bridge::DesktopHostBridgeManager>() {
            mgr.boost_permission_watch();
        }
        AccessibilityStatus {
            required: true,
            trusted: snapshot.accessibility,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        accessibility_status()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn reads_macos_microphone_authorization_without_requesting_access() {
        let status = system_microphone_permission(false).await.unwrap();
        assert!(matches!(status, "prompt" | "denied" | "granted"));
    }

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
