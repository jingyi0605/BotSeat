use tauri::{AppHandle, WebviewWindow};

use crate::error::DesktopResult;
use crate::window::configure_overlay_panel_window;

/// Configures a BotDock `WebviewWindow` on macOS as a non-activating floating panel visible
/// across all Spaces and full-screen apps so clicking never pulls `main` to front.
pub fn configure_macos_botdock_window(
    window: &WebviewWindow,
    focusable: bool,
) -> DesktopResult<()> {
    configure_overlay_panel_window(window, focusable);
    Ok(())
}

/// Probes whether macOS Accessibility permission is granted for system-wide global drag observation.
pub fn has_accessibility_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "ApplicationServices", kind = "framework")]
        unsafe extern "C" {
            fn AXIsProcessTrusted() -> bool;
        }
        unsafe { AXIsProcessTrusted() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Starts the low-overhead global cross-app drag detector:
/// - Completely dormant when `BotDock` is `Off`, `Snoozed`, or `Composer` (near-zero CPU).
/// - On macOS: monitors `NSDragPboard` (`NSPasteboardNameDrag`) `changeCount` combined with
///   left mouse button state (`CGEventSourceButtonState`) to detect Finder/Photos/Desktop file
///   drags globally, switching `Compact -> Invitation`, and smoothly reverting after 80ms once
///   the mouse is released without a drop.
pub fn start_global_drag_monitor(app: AppHandle) {
    #[cfg(target_os = "macos")]
    {
        std::thread::Builder::new()
            .name("botseat-botdock-drag-monitor".to_string())
            .spawn(move || {
                macos_drag_impl::run_drag_monitor(app);
            })
            .ok();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
    }
}

#[cfg(target_os = "macos")]
mod macos_drag_impl {
    use std::time::{Duration, Instant};

    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;
    use tauri::{AppHandle, Manager};

    use crate::botdock::global_drag::DRAG_LEAVE_DEBOUNCE_MS;
    use crate::botdock::model::BotDockSurface;
    use crate::botdock::{BotDockController, sync_botdock_surface_windows};
    use crate::prefs::PrefsStore;

    const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: i32 = 0;
    const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
    }

    fn read_drag_pasteboard_state() -> (isize, bool) {
        let name = NSString::from_str("Apple CFPasteboard drag");
        let pb = NSPasteboard::pasteboardWithName(&name);
        let count = pb.changeCount();
        let has_files = pb.types().is_some_and(|types| {
            let file_url = NSString::from_str("public.file-url");
            let file_promise = NSString::from_str("com.apple.NSFilePromiseItemMetaData");
            let filenames = NSString::from_str("NSFilenamesPboardType");
            types.containsObject(&file_url)
                || types.containsObject(&file_promise)
                || types.containsObject(&filenames)
        });
        (count, has_files)
    }

    pub fn run_drag_monitor(app: AppHandle) {
        let mut last_change_count: Option<isize> = None;
        let mut drag_active = false;
        let mut release_started_at: Option<Instant> = None;
        // Like the original `refreshGlobalDrag`, watching drags across apps needs macOS
        // Accessibility trust; re-probe every 2s so a grant from Settings applies without restart.
        let mut trusted = super::has_accessibility_permission();
        let mut trust_checked_at = Instant::now();

        loop {
            if trust_checked_at.elapsed() >= Duration::from_secs(2) {
                trusted = super::has_accessibility_permission();
                trust_checked_at = Instant::now();
            }
            if !trusted {
                drag_active = false;
                release_started_at = None;
                last_change_count = None;
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }

            let surface = app
                .try_state::<BotDockController>()
                .map(|c| c.current_surface())
                .unwrap_or(BotDockSurface::Off);

            if !matches!(
                surface,
                BotDockSurface::Compact | BotDockSurface::Invitation
            ) {
                drag_active = false;
                release_started_at = None;
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }

            std::thread::sleep(Duration::from_millis(60));

            let (count, has_files) = read_drag_pasteboard_state();
            let left_down = unsafe {
                CGEventSourceButtonState(
                    K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION,
                    K_CG_MOUSE_BUTTON_LEFT,
                )
            };

            let prev = last_change_count.replace(count);
            if prev.is_some_and(|p| p != count) && left_down && has_files {
                release_started_at = None;
                if !drag_active {
                    drag_active = true;
                    if let (Some(ctrl), Some(prefs)) = (
                        app.try_state::<BotDockController>(),
                        app.try_state::<PrefsStore>(),
                    ) {
                        if let Ok(next_surf) = ctrl.set_drag_invitation(true) {
                            sync_botdock_surface_windows(&app, &prefs, next_surf, surface);
                        }
                    }
                }
            } else if drag_active && !left_down {
                let since = release_started_at.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_millis(DRAG_LEAVE_DEBOUNCE_MS) {
                    drag_active = false;
                    release_started_at = None;
                    if let (Some(ctrl), Some(prefs)) = (
                        app.try_state::<BotDockController>(),
                        app.try_state::<PrefsStore>(),
                    ) {
                        if let Ok(next_surf) = ctrl.set_drag_invitation(false) {
                            sync_botdock_surface_windows(&app, &prefs, next_surf, surface);
                        }
                    }
                }
            }
        }
    }
}
