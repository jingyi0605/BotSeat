//! Programmable deterministic `FakeHostScreenPlatform` for automated testing of the full
//! `ScreenController` state machine, pixel diffing, stability waits, privacy black-out,
//! Background AX non-downgrade, high-risk confirmation, and `Escx2`/24pt takeover (`FP-090`).

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::host_bridge::{
    AxListItem, DisplayInfo, HostScreenAxTarget, ScreenBounds, ScreenSessionState, TargetInspection,
};

use crate::screen::capture_budget::RawRgbaFrame;
use crate::screen::platform::{HostScreenPlatform, PrivacyWindowRect, ScreenPermissionsSnapshot};

#[derive(Debug, Default)]
pub struct FakePlatformInner {
    pub permissions: ScreenPermissionsSnapshot,
    pub displays: Vec<DisplayInfo>,
    pub frame_queue: VecDeque<RawRgbaFrame>,
    pub default_frame: Option<RawRgbaFrame>,
    pub visible_windows: Vec<PrivacyWindowRect>,
    pub target_inspection: Option<TargetInspection>,
    pub ax_items: Vec<AxListItem>,
    pub running_apps: Vec<(String, Option<String>, u32)>,
    pub overlay_history: Vec<(ScreenSessionState, Option<String>)>,
    pub recorded_events: Vec<String>,
    pub permission_prompts: Vec<String>,
    pub input_monitor_fail: bool,
    pub ax_unsupported: bool,
    pub list_visible_windows_fail: bool,
    pub inspect_target_fail: bool,
    pub step_delay_ms: u64,
}

/// Deterministic in-memory `HostScreenPlatform` for comprehensive testing without TCC popups.
pub struct FakeHostScreenPlatform {
    inner: Mutex<FakePlatformInner>,
    pub release_all_count: AtomicUsize,
    pub drive_call_count: AtomicUsize,
    pub monitor_active: AtomicBool,
}

impl Default for FakeHostScreenPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeHostScreenPlatform {
    pub fn new() -> Self {
        let mut inner = FakePlatformInner {
            permissions: ScreenPermissionsSnapshot {
                screen_recording: true,
                accessibility: true,
            },
            displays: vec![DisplayInfo {
                id: "display-main".to_owned(),
                name: "Primary Display".to_owned(),
                primary: true,
                bounds: ScreenBounds {
                    x: 0.0,
                    y: 0.0,
                    width: 1280.0,
                    height: 720.0,
                },
                scale_factor: 2.0,
            }],
            default_frame: Some(solid_rgba_frame(1280, 720, [180, 180, 180, 255])),
            ..Default::default()
        };
        inner.running_apps.push((
            "Safari".to_owned(),
            Some("com.apple.Safari".to_owned()),
            1001,
        ));
        Self {
            inner: Mutex::new(inner),
            release_all_count: AtomicUsize::new(0),
            drive_call_count: AtomicUsize::new(0),
            monitor_active: AtomicBool::new(false),
        }
    }

    pub fn with_mut<R>(&self, f: impl FnOnce(&mut FakePlatformInner) -> R) -> R {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut g)
    }

    pub fn recorded_events(&self) -> Vec<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recorded_events
            .clone()
    }

    async fn wait_for_step_delay(&self) {
        let delay = self.with_mut(|p| p.step_delay_ms);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
    }
}

pub fn solid_rgba_frame(width: u32, height: u32, rgba: [u8; 4]) -> RawRgbaFrame {
    let mut buf = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for _ in 0..(width as usize * height as usize) {
        buf.extend_from_slice(&rgba);
    }
    RawRgbaFrame {
        width,
        height,
        rgba: buf,
    }
}

#[async_trait]
impl HostScreenPlatform for FakeHostScreenPlatform {
    async fn check_permissions(&self) -> Result<ScreenPermissionsSnapshot, CoreError> {
        Ok(self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .permissions)
    }

    async fn prompt_permission_guidance(&self, permission: &str) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .permission_prompts
            .push(permission.to_owned());
    }

    async fn list_displays(&self) -> Result<Vec<DisplayInfo>, CoreError> {
        Ok(self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .displays
            .clone())
    }

    async fn capture_display_rgba(&self, _display_id: &str) -> Result<RawRgbaFrame, CoreError> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = g.frame_queue.pop_front() {
            return Ok(f);
        }
        g.default_frame
            .clone()
            .ok_or_else(|| CoreError::unavailable("capture_failed", "No default frame configured"))
    }

    async fn list_visible_windows(
        &self,
        _display_id: &str,
    ) -> Result<Vec<PrivacyWindowRect>, CoreError> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.list_visible_windows_fail {
            return Err(CoreError::unavailable(
                "window_list_failed",
                "Simulated OS window enumeration error",
            ));
        }
        Ok(g.visible_windows.clone())
    }

    async fn install_input_monitor(&self) -> Result<(), CoreError> {
        let fail = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .input_monitor_fail;
        if fail {
            return Err(CoreError::unavailable(
                "input_monitor_unavailable",
                "Simulated global input monitor failure",
            ));
        }
        self.monitor_active.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn uninstall_input_monitor(&self) {
        self.monitor_active.store(false, Ordering::SeqCst);
    }

    async fn set_overlay_state(&self, state: ScreenSessionState, display_id: Option<&str>) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .overlay_history
            .push((state, display_id.map(str::to_owned)));
    }

    async fn inspect_target(
        &self,
        _global_pos: Option<(f64, f64)>,
        _ax_target: Option<&HostScreenAxTarget>,
    ) -> Result<Option<TargetInspection>, CoreError> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.inspect_target_fail {
            return Err(CoreError::unavailable(
                "ax_inspect_failed",
                "Simulated accessibility inspection failure",
            ));
        }
        Ok(g.target_inspection.clone())
    }

    async fn drive_click(
        &self,
        global_x: f64,
        global_y: f64,
        button: &str,
        count: u32,
        _modifiers: &[String],
    ) -> Result<(), CoreError> {
        self.wait_for_step_delay().await;
        self.drive_call_count.fetch_add(1, Ordering::SeqCst);
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recorded_events
            .push(format!(
                "click:{global_x:.1},{global_y:.1}:{button}x{count}"
            ));
        Ok(())
    }

    async fn drive_move(&self, global_x: f64, global_y: f64) -> Result<(), CoreError> {
        self.drive_call_count.fetch_add(1, Ordering::SeqCst);
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recorded_events
            .push(format!("move:{global_x:.1},{global_y:.1}"));
        Ok(())
    }

    async fn drive_drag(
        &self,
        points: &[(f64, f64)],
        hold_duration_ms: u64,
    ) -> Result<(), CoreError> {
        self.wait_for_step_delay().await;
        self.drive_call_count.fetch_add(1, Ordering::SeqCst);
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recorded_events
            .push(format!("drag:{}pts:{hold_duration_ms}ms", points.len()));
        Ok(())
    }

    async fn drive_type(&self, text: &str) -> Result<(), CoreError> {
        self.drive_call_count.fetch_add(1, Ordering::SeqCst);
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recorded_events
            .push(format!("type:len={}", text.len()));
        Ok(())
    }

    async fn drive_key(&self, key: &str, modifiers: &[String]) -> Result<(), CoreError> {
        self.drive_call_count.fetch_add(1, Ordering::SeqCst);
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recorded_events
            .push(format!("key:{}:{key}", modifiers.join("+")));
        Ok(())
    }

    async fn drive_scroll(
        &self,
        global_x: f64,
        global_y: f64,
        direction: &str,
        amount: i32,
    ) -> Result<(), CoreError> {
        self.drive_call_count.fetch_add(1, Ordering::SeqCst);
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recorded_events
            .push(format!(
                "scroll:{global_x:.1},{global_y:.1}:{direction}:{amount}"
            ));
        Ok(())
    }

    async fn release_all_inputs(&self) {
        self.release_all_count.fetch_add(1, Ordering::SeqCst);
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recorded_events
            .push("release_all".to_owned());
    }

    async fn ax_press(
        &self,
        _global_pos: Option<(f64, f64)>,
        _target: Option<&HostScreenAxTarget>,
    ) -> Result<(), CoreError> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.ax_unsupported {
            return Err(CoreError::validation(
                "ax_unsupported",
                "Target control does not support accessibility press; will not downgrade to Drive",
            ));
        }
        g.recorded_events.push("ax_press".to_owned());
        Ok(())
    }

    async fn ax_focus(
        &self,
        _global_pos: Option<(f64, f64)>,
        _target: Option<&HostScreenAxTarget>,
    ) -> Result<(), CoreError> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.ax_unsupported {
            return Err(CoreError::validation(
                "ax_unsupported",
                "Target control does not support accessibility focus",
            ));
        }
        g.recorded_events.push("ax_focus".to_owned());
        Ok(())
    }

    async fn ax_insert_text(
        &self,
        _global_pos: Option<(f64, f64)>,
        _target: Option<&HostScreenAxTarget>,
        text: &str,
        replace: bool,
    ) -> Result<(), CoreError> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.ax_unsupported {
            return Err(CoreError::validation(
                "ax_unsupported",
                "Target control does not support accessibility text insertion",
            ));
        }
        g.recorded_events.push(format!(
            "ax_insert_text:len={}:replace={replace}",
            text.len()
        ));
        Ok(())
    }

    async fn focus_app(
        &self,
        app: Option<&str>,
        bundle_id: Option<&str>,
        pid: Option<u32>,
    ) -> Result<(), CoreError> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recorded_events
            .push(format!("focus_app:{app:?}:{bundle_id:?}:{pid:?}"));
        Ok(())
    }

    async fn list_ax_items(
        &self,
        _app: Option<&str>,
        _bundle_id: Option<&str>,
        _pid: Option<u32>,
        max_items: usize,
    ) -> Result<Vec<AxListItem>, CoreError> {
        Ok(self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ax_items
            .iter()
            .take(max_items)
            .cloned()
            .collect())
    }

    async fn list_running_apps(&self) -> Result<Vec<(String, Option<String>, u32)>, CoreError> {
        Ok(self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .running_apps
            .clone())
    }
}
