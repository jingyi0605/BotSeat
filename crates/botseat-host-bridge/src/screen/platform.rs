//! Thin OS abstraction trait (`HostScreenPlatform`) isolating macOS/Windows/Linux native
//! capture, input injection, accessibility, privacy window listing, and overlay hooks (`FP-090`).

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::host_bridge::{
    AxListItem, DisplayInfo, HostScreenAxTarget, ScreenBounds, ScreenSessionState, TargetInspection,
};

use crate::screen::capture_budget::RawRgbaFrame;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenPermissionsSnapshot {
    pub screen_recording: bool,
    pub accessibility: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrivacyWindowRect {
    pub bundle_id: Option<String>,
    pub process_name: Option<String>,
    pub window_title: Option<String>,
    /// Window rectangle in global screen logical coordinates.
    pub bounds: ScreenBounds,
}

/// Real (non-injected) user input events detected by the platform's global listener.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UserInputEvent {
    /// Authentic non-injected Escape key press at monotonic `timestamp_ms`.
    EscapeKey { timestamp_ms: u64 },
    /// Authentic non-injected key press (other than Esc) during Drive.
    KeyPress { timestamp_ms: u64 },
    /// Authentic non-injected mouse click during Drive.
    MouseClick { timestamp_ms: u64 },
    /// Authentic non-injected pointer movement delta in logical points.
    MouseMoveDelta { dx: f64, dy: f64, timestamp_ms: u64 },
    /// Explicit Stop button clicked in the overlay banner.
    OverlayStopClicked,
    /// OS entering sleep / suspend.
    SystemSuspend,
}

/// Cross-platform OS adapter for local screen control (`apps/desktop/src-tauri` implements
/// macOS ScreenCaptureKit/CGEvent/AXUIElement, Windows DXGI/SendInput/UIA, Linux X11).
#[async_trait]
pub trait HostScreenPlatform: Send + Sync {
    async fn check_permissions(&self) -> Result<ScreenPermissionsSnapshot, CoreError>;

    /// Guide the user to OS system preferences when permissions are missing (e.g. macOS TCC).
    async fn prompt_permission_guidance(&self, permission: &str);

    async fn list_displays(&self) -> Result<Vec<DisplayInfo>, CoreError>;

    /// Capture raw 4-byte-per-pixel RGBA frame of `display_id` (lazy: no JPEG encoding yet!).
    async fn capture_display_rgba(&self, display_id: &str) -> Result<RawRgbaFrame, CoreError>;

    /// Enumerate currently visible windows for privacy masking before encoding.
    async fn list_visible_windows(
        &self,
        display_id: &str,
    ) -> Result<Vec<PrivacyWindowRect>, CoreError>;

    /// Install global non-injected input monitor (required BEFORE entering Drive mode).
    async fn install_input_monitor(&self) -> Result<(), CoreError>;

    /// Uninstall global input monitor when screen session returns to `idle`.
    async fn uninstall_input_monitor(&self);

    /// Show or update the capture-excluded overlay border (`NSWindowSharingNone` / `WDA_EXCLUDEFROMCAPTURE`).
    async fn set_overlay_state(&self, state: ScreenSessionState, display_id: Option<&str>);

    /// Inspect accessibility metadata of the target at `(global_x, global_y)` or focused control.
    /// NEVER reads password / secure field values.
    async fn inspect_target(
        &self,
        global_pos: Option<(f64, f64)>,
        ax_target: Option<&HostScreenAxTarget>,
    ) -> Result<Option<TargetInspection>, CoreError>;

    // --- Drive mode input injection (tags events with exclusive injection marker) ---
    async fn drive_click(
        &self,
        global_x: f64,
        global_y: f64,
        button: &str,
        count: u32,
        modifiers: &[String],
    ) -> Result<(), CoreError>;

    async fn drive_move(&self, global_x: f64, global_y: f64) -> Result<(), CoreError>;

    async fn drive_drag(
        &self,
        points: &[(f64, f64)],
        hold_duration_ms: u64,
    ) -> Result<(), CoreError>;

    async fn drive_type(&self, text: &str) -> Result<(), CoreError>;

    async fn drive_key(&self, key: &str, modifiers: &[String]) -> Result<(), CoreError>;

    async fn drive_scroll(
        &self,
        global_x: f64,
        global_y: f64,
        direction: &str,
        amount: i32,
    ) -> Result<(), CoreError>;

    /// Release ALL held mouse buttons and keyboard modifiers immediately (`releaseAll`).
    async fn release_all_inputs(&self);

    // --- Background accessibility operations (NEVER move real cursor, NEVER downgrade to Drive) ---
    async fn ax_press(
        &self,
        global_pos: Option<(f64, f64)>,
        target: Option<&HostScreenAxTarget>,
    ) -> Result<(), CoreError>;

    async fn ax_focus(
        &self,
        global_pos: Option<(f64, f64)>,
        target: Option<&HostScreenAxTarget>,
    ) -> Result<(), CoreError>;

    async fn ax_insert_text(
        &self,
        global_pos: Option<(f64, f64)>,
        target: Option<&HostScreenAxTarget>,
        text: &str,
        replace: bool,
    ) -> Result<(), CoreError>;

    async fn focus_app(
        &self,
        app: Option<&str>,
        bundle_id: Option<&str>,
        pid: Option<u32>,
    ) -> Result<(), CoreError>;

    /// List up to `max_items` (<= 40) accessibility controls (secure fields stripped of title/id).
    async fn list_ax_items(
        &self,
        app: Option<&str>,
        bundle_id: Option<&str>,
        pid: Option<u32>,
        max_items: usize,
    ) -> Result<Vec<AxListItem>, CoreError>;

    /// List up to 30 running foreground/GUI applications.
    async fn list_running_apps(&self) -> Result<Vec<(String, Option<String>, u32)>, CoreError>;
}
