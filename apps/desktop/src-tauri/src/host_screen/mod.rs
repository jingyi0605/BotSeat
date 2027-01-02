//! Native desktop `HostScreenPlatform` implementation, capture-proof overlay windows,
//! Fail-Closed countdown confirmation dialog, and Tauri IPC bridge (`FP-090`).

pub mod confirm;
pub mod overlay;

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
use self::linux as platform_impl;
#[cfg(target_os = "macos")]
use self::macos as platform_impl;
#[cfg(target_os = "windows")]
use self::windows as platform_impl;

use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::host_bridge::{
    AxListItem, DisplayInfo, HostScreenAxTarget, ScreenSessionState, TargetInspection,
};
use botseat_host_bridge::screen::{
    HostScreenPlatform, PrivacyWindowRect, RawRgbaFrame, ScreenController,
    ScreenPermissionsSnapshot, UserInputEvent,
};
use tauri::AppHandle;
use tokio::sync::mpsc;

use self::confirm::DesktopConfirmResponder;
use self::overlay::{OverlayDisplayBounds, ScreenControlOverlayManager};

pub struct DesktopHostScreenPlatform {
    overlay: Arc<ScreenControlOverlayManager>,
    confirm: Arc<DesktopConfirmResponder>,
    monitor: Mutex<Option<platform_impl::InputMonitorHandle>>,
    controller_weak: Mutex<Option<Weak<ScreenController>>>,
}

impl DesktopHostScreenPlatform {
    pub fn new(app: AppHandle) -> Self {
        Self {
            overlay: Arc::new(ScreenControlOverlayManager::new(app.clone())),
            confirm: Arc::new(DesktopConfirmResponder::new(app)),
            monitor: Mutex::new(None),
            controller_weak: Mutex::new(None),
        }
    }

    pub fn attach_controller(&self, controller: &Arc<ScreenController>) {
        if let Ok(mut g) = self.controller_weak.lock() {
            *g = Some(Arc::downgrade(controller));
        }
    }

    pub fn overlay(&self) -> &Arc<ScreenControlOverlayManager> {
        &self.overlay
    }

    pub fn confirm_responder(&self) -> &Arc<DesktopConfirmResponder> {
        &self.confirm
    }

    pub fn is_screen_supported_sync() -> bool {
        platform_impl::is_screen_supported()
    }

    pub fn permissions_snapshot_sync() -> ScreenPermissionsSnapshot {
        platform_impl::check_permissions()
    }

    pub fn request_permission_sync(permission: &str) -> ScreenPermissionsSnapshot {
        platform_impl::prompt_permission_guidance(permission);
        platform_impl::check_permissions()
    }

    fn resolve_display_bounds(display_id: Option<&str>) -> Option<OverlayDisplayBounds> {
        let displays = platform_impl::list_displays().ok()?;
        let chosen = display_id
            .and_then(|id| displays.iter().find(|d| d.id == id))
            .or_else(|| displays.iter().find(|d| d.primary))
            .or_else(|| displays.first())?;
        // macOS CoreGraphics bounds are logical points; Windows `GetMonitorInfoW` and Linux X11
        // XRandR report physical virtual-desktop pixels.
        let physical = !cfg!(target_os = "macos");
        Some(OverlayDisplayBounds {
            x: chosen.bounds.x.round() as i32,
            y: chosen.bounds.y.round() as i32,
            width: chosen.bounds.width.round() as i32,
            height: chosen.bounds.height.round() as i32,
            scale_factor: chosen.scale_factor.clamp(1.0, 4.0),
            physical,
        })
    }
}

#[async_trait]
impl HostScreenPlatform for DesktopHostScreenPlatform {
    async fn check_permissions(&self) -> Result<ScreenPermissionsSnapshot, CoreError> {
        Ok(platform_impl::check_permissions())
    }

    async fn prompt_permission_guidance(&self, permission: &str) {
        let perm = permission.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            platform_impl::prompt_permission_guidance(&perm);
        })
        .await;
    }

    async fn list_displays(&self) -> Result<Vec<DisplayInfo>, CoreError> {
        tokio::task::spawn_blocking(platform_impl::list_displays)
            .await
            .map_err(|e| CoreError::unavailable("display_list_join", e.to_string()))?
    }

    async fn capture_display_rgba(&self, display_id: &str) -> Result<RawRgbaFrame, CoreError> {
        let id = display_id.to_owned();
        tokio::task::spawn_blocking(move || platform_impl::capture_display_rgba(&id))
            .await
            .map_err(|e| CoreError::unavailable("screen_capture_join", e.to_string()))?
    }

    async fn list_visible_windows(
        &self,
        display_id: &str,
    ) -> Result<Vec<PrivacyWindowRect>, CoreError> {
        let id = display_id.to_owned();
        tokio::task::spawn_blocking(move || platform_impl::list_visible_windows(&id))
            .await
            .map_err(|e| CoreError::unavailable("window_list_join", e.to_string()))?
    }

    async fn install_input_monitor(&self) -> Result<(), CoreError> {
        {
            if let Ok(g) = self.monitor.lock()
                && g.is_some()
            {
                return Ok(());
            }
        }
        let (tx, mut rx) = mpsc::unbounded_channel::<UserInputEvent>();
        let handle = platform_impl::install_input_monitor(tx)?;
        if let Ok(mut g) = self.monitor.lock() {
            if let Some(prev) = g.replace(handle) {
                platform_impl::uninstall_input_monitor(prev);
            }
        }

        let weak = self.controller_weak.lock().ok().and_then(|g| g.clone());
        tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                if let Some(ctrl) = weak.as_ref().and_then(Weak::upgrade) {
                    ctrl.handle_user_input_event(ev).await;
                } else {
                    break;
                }
            }
        });
        Ok(())
    }

    async fn uninstall_input_monitor(&self) {
        let taken = self.monitor.lock().ok().and_then(|mut g| g.take());
        if let Some(handle) = taken {
            platform_impl::uninstall_input_monitor(handle);
        }
    }

    async fn set_overlay_state(&self, state: ScreenSessionState, display_id: Option<&str>) {
        let bounds = if state == ScreenSessionState::Idle {
            self.confirm.cancel_active();
            None
        } else {
            Self::resolve_display_bounds(display_id)
        };
        self.overlay.update_state(state, bounds);
    }

    async fn inspect_target(
        &self,
        global_pos: Option<(f64, f64)>,
        ax_target: Option<&HostScreenAxTarget>,
    ) -> Result<Option<TargetInspection>, CoreError> {
        let target_owned = ax_target.cloned();
        tokio::task::spawn_blocking(move || {
            platform_impl::inspect_target(global_pos, target_owned.as_ref())
        })
        .await
        .map_err(|e| CoreError::unavailable("inspect_target_join", e.to_string()))?
    }

    async fn drive_click(
        &self,
        global_x: f64,
        global_y: f64,
        button: &str,
        count: u32,
        modifiers: &[String],
    ) -> Result<(), CoreError> {
        let btn = button.to_owned();
        let mods = modifiers.to_vec();
        tokio::task::spawn_blocking(move || {
            platform_impl::drive_click(global_x, global_y, &btn, count, &mods)
        })
        .await
        .map_err(|e| CoreError::unavailable("drive_click_join", e.to_string()))?
    }

    async fn drive_move(&self, global_x: f64, global_y: f64) -> Result<(), CoreError> {
        tokio::task::spawn_blocking(move || platform_impl::drive_move(global_x, global_y))
            .await
            .map_err(|e| CoreError::unavailable("drive_move_join", e.to_string()))?
    }

    async fn drive_drag(
        &self,
        points: &[(f64, f64)],
        hold_duration_ms: u64,
    ) -> Result<(), CoreError> {
        let pts = points.to_vec();
        tokio::task::spawn_blocking(move || platform_impl::drive_drag(&pts, hold_duration_ms))
            .await
            .map_err(|e| CoreError::unavailable("drive_drag_join", e.to_string()))?
    }

    async fn drive_type(&self, text: &str) -> Result<(), CoreError> {
        let txt = text.to_owned();
        tokio::task::spawn_blocking(move || platform_impl::drive_type(&txt))
            .await
            .map_err(|e| CoreError::unavailable("drive_type_join", e.to_string()))?
    }

    async fn drive_key(&self, key: &str, modifiers: &[String]) -> Result<(), CoreError> {
        let k = key.to_owned();
        let mods = modifiers.to_vec();
        tokio::task::spawn_blocking(move || platform_impl::drive_key(&k, &mods))
            .await
            .map_err(|e| CoreError::unavailable("drive_key_join", e.to_string()))?
    }

    async fn drive_scroll(
        &self,
        global_x: f64,
        global_y: f64,
        direction: &str,
        amount: i32,
    ) -> Result<(), CoreError> {
        let dir = direction.to_owned();
        tokio::task::spawn_blocking(move || {
            platform_impl::drive_scroll(global_x, global_y, &dir, amount)
        })
        .await
        .map_err(|e| CoreError::unavailable("drive_scroll_join", e.to_string()))?
    }

    async fn release_all_inputs(&self) {
        let _ = tokio::task::spawn_blocking(platform_impl::release_all_inputs).await;
    }

    async fn ax_press(
        &self,
        global_pos: Option<(f64, f64)>,
        target: Option<&HostScreenAxTarget>,
    ) -> Result<(), CoreError> {
        let target_owned = target.cloned();
        tokio::task::spawn_blocking(move || {
            platform_impl::ax_press(global_pos, target_owned.as_ref())
        })
        .await
        .map_err(|e| CoreError::unavailable("ax_press_join", e.to_string()))?
    }

    async fn ax_focus(
        &self,
        global_pos: Option<(f64, f64)>,
        target: Option<&HostScreenAxTarget>,
    ) -> Result<(), CoreError> {
        let target_owned = target.cloned();
        tokio::task::spawn_blocking(move || {
            platform_impl::ax_focus(global_pos, target_owned.as_ref())
        })
        .await
        .map_err(|e| CoreError::unavailable("ax_focus_join", e.to_string()))?
    }

    async fn ax_insert_text(
        &self,
        global_pos: Option<(f64, f64)>,
        target: Option<&HostScreenAxTarget>,
        text: &str,
        replace: bool,
    ) -> Result<(), CoreError> {
        let target_owned = target.cloned();
        let txt = text.to_owned();
        tokio::task::spawn_blocking(move || {
            platform_impl::ax_insert_text(global_pos, target_owned.as_ref(), &txt, replace)
        })
        .await
        .map_err(|e| CoreError::unavailable("ax_insert_text_join", e.to_string()))?
    }

    async fn focus_app(
        &self,
        app: Option<&str>,
        bundle_id: Option<&str>,
        pid: Option<u32>,
    ) -> Result<(), CoreError> {
        let a = app.map(str::to_owned);
        let b = bundle_id.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            platform_impl::focus_app(a.as_deref(), b.as_deref(), pid)
        })
        .await
        .map_err(|e| CoreError::unavailable("focus_app_join", e.to_string()))?
    }

    async fn list_ax_items(
        &self,
        app: Option<&str>,
        bundle_id: Option<&str>,
        pid: Option<u32>,
        max_items: usize,
    ) -> Result<Vec<AxListItem>, CoreError> {
        let a = app.map(str::to_owned);
        let b = bundle_id.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            platform_impl::list_ax_items(a.as_deref(), b.as_deref(), pid, max_items)
        })
        .await
        .map_err(|e| CoreError::unavailable("list_ax_items_join", e.to_string()))?
    }

    async fn list_running_apps(&self) -> Result<Vec<(String, Option<String>, u32)>, CoreError> {
        tokio::task::spawn_blocking(platform_impl::list_running_apps)
            .await
            .map_err(|e| CoreError::unavailable("list_running_apps_join", e.to_string()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_lists_displays_and_checks_permissions_without_panicking() {
        let perms = DesktopHostScreenPlatform::permissions_snapshot_sync();
        // Pure smoke check: on macOS returns TCC snapshot, on Windows returns true/true
        let _ = (perms.screen_recording, perms.accessibility);
        #[cfg(target_os = "macos")]
        {
            let displays = platform_impl::list_displays().expect("macOS must report >= 1 display");
            assert!(!displays.is_empty());
            assert!(displays.iter().any(|d| d.primary));
        }
    }
}
