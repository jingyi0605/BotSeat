use tauri::{AppHandle, WebviewWindow};

use crate::error::DesktopResult;

/// Configures a BotDock `WebviewWindow` on Windows/Linux as a borderless top-most toolbar window
/// without triggering the OS titlebar right-click system menu during custom pointer drag.
pub fn configure_windows_botdock_window(
    window: &WebviewWindow,
    focusable: bool,
) -> DesktopResult<()> {
    let _ = window.set_always_on_top(true);
    let _ = window.set_skip_taskbar(true);
    let _ = window.set_focusable(focusable);
    Ok(())
}

/// Starts Windows Shell drag-image detection (`SysDragImage` window) so dragging files from
/// Explorer triggers the BotDock invitation surface automatically.
pub fn start_windows_drag_monitor(app: AppHandle) {
    #[cfg(target_os = "windows")]
    {
        std::thread::Builder::new()
            .name("botseat-win-drag-monitor".to_string())
            .spawn(move || {
                win_drag_impl::run_windows_drag_monitor(app);
            })
            .ok();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = app;
    }
}

#[cfg(target_os = "windows")]
mod win_drag_impl {
    use std::time::{Duration, Instant};

    use tauri::{AppHandle, Manager};
    use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
    use windows::core::PCWSTR;

    use crate::botdock::global_drag::DRAG_LEAVE_DEBOUNCE_MS;
    use crate::botdock::model::BotDockSurface;
    use crate::botdock::{BotDockController, sync_botdock_surface_windows};
    use crate::prefs::PrefsStore;

    fn is_shell_drag_image_present() -> bool {
        let class_name: Vec<u16> = "SysDragImage\0".encode_utf16().collect();
        unsafe {
            FindWindowW(PCWSTR(class_name.as_ptr()), PCWSTR::null())
                .map(|hwnd| !hwnd.0.is_null())
                .unwrap_or(false)
        }
    }

    pub fn run_windows_drag_monitor(app: AppHandle) {
        let mut drag_active = false;
        let mut release_started: Option<Instant> = None;

        loop {
            let surface = app
                .try_state::<BotDockController>()
                .map(|c| c.current_surface())
                .unwrap_or(BotDockSurface::Off);

            if !matches!(
                surface,
                BotDockSurface::Compact | BotDockSurface::Invitation
            ) {
                drag_active = false;
                release_started = None;
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }

            std::thread::sleep(Duration::from_millis(60));
            let dragging = is_shell_drag_image_present();

            if dragging {
                release_started = None;
                if !drag_active {
                    drag_active = true;
                    if let (Some(ctrl), Some(prefs)) = (
                        app.try_state::<BotDockController>(),
                        app.try_state::<PrefsStore>(),
                    ) {
                        if let Ok(next) = ctrl.set_drag_invitation(true) {
                            sync_botdock_surface_windows(&app, &prefs, next, surface);
                        }
                    }
                }
            } else if drag_active {
                let since = release_started.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_millis(DRAG_LEAVE_DEBOUNCE_MS) {
                    drag_active = false;
                    release_started = None;
                    if let (Some(ctrl), Some(prefs)) = (
                        app.try_state::<BotDockController>(),
                        app.try_state::<PrefsStore>(),
                    ) {
                        if let Ok(next) = ctrl.set_drag_invitation(false) {
                            sync_botdock_surface_windows(&app, &prefs, next, surface);
                        }
                    }
                }
            }
        }
    }
}
