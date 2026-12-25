//! Fallback Linux implementation for `HostScreenPlatform` (pluggable backend stub).

use botseat_core::CoreError;
use botseat_core::host_bridge::{
    AxListItem, DisplayInfo, HostScreenAxTarget, ScreenBounds, TargetInspection,
};
use botseat_host_bridge::screen::{
    PrivacyWindowRect, RawRgbaFrame, ScreenPermissionsSnapshot, UserInputEvent,
};
use tokio::sync::mpsc;

pub fn check_permissions() -> ScreenPermissionsSnapshot {
    ScreenPermissionsSnapshot {
        screen_recording: false,
        accessibility: false,
    }
}

pub fn prompt_permission_guidance(_permission: &str) {}

pub fn list_displays() -> Result<Vec<DisplayInfo>, CoreError> {
    Ok(vec![DisplayInfo {
        id: "primary".to_owned(),
        name: "Primary Display".to_owned(),
        primary: true,
        bounds: ScreenBounds {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1080.0,
        },
        scale_factor: 1.0,
    }])
}

pub fn capture_display_rgba(_display_id: &str) -> Result<RawRgbaFrame, CoreError> {
    Err(CoreError::unavailable(
        "screen_unsupported",
        "Native Linux local screen control backend is not enabled in this build",
    ))
}

pub fn list_visible_windows(_display_id: &str) -> Result<Vec<PrivacyWindowRect>, CoreError> {
    Ok(Vec::new())
}

pub struct InputMonitorHandle;

pub fn install_input_monitor(
    _tx: mpsc::UnboundedSender<UserInputEvent>,
) -> Result<InputMonitorHandle, CoreError> {
    Err(CoreError::unavailable(
        "screen_unsupported",
        "Native Linux input monitor is not enabled in this build",
    ))
}

pub fn uninstall_input_monitor(_handle: InputMonitorHandle) {}

pub fn inspect_target(
    _global_pos: Option<(f64, f64)>,
    _ax_target: Option<&HostScreenAxTarget>,
) -> Result<Option<TargetInspection>, CoreError> {
    Ok(None)
}

pub fn drive_click(
    _global_x: f64,
    _global_y: f64,
    _button: &str,
    _count: u32,
    _modifiers: &[String],
) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "screen_unsupported",
        "Native Linux input injection is not enabled",
    ))
}

pub fn drive_move(_global_x: f64, _global_y: f64) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "screen_unsupported",
        "Native Linux input injection is not enabled",
    ))
}

pub fn drive_drag(_points: &[(f64, f64)], _hold_duration_ms: u64) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "screen_unsupported",
        "Native Linux input injection is not enabled",
    ))
}

pub fn drive_type(_text: &str) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "screen_unsupported",
        "Native Linux input injection is not enabled",
    ))
}

pub fn drive_key(_key: &str, _modifiers: &[String]) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "screen_unsupported",
        "Native Linux input injection is not enabled",
    ))
}

pub fn drive_scroll(
    _global_x: f64,
    _global_y: f64,
    _direction: &str,
    _amount: i32,
) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "screen_unsupported",
        "Native Linux input injection is not enabled",
    ))
}

pub fn release_all_inputs() {}

pub fn ax_press(
    _global_pos: Option<(f64, f64)>,
    _target: Option<&HostScreenAxTarget>,
) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "ax_unsupported",
        "Background accessibility is unavailable on Linux in this build",
    ))
}

pub fn ax_focus(
    _global_pos: Option<(f64, f64)>,
    _target: Option<&HostScreenAxTarget>,
) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "ax_unsupported",
        "Background accessibility is unavailable on Linux in this build",
    ))
}

pub fn ax_insert_text(
    _global_pos: Option<(f64, f64)>,
    _target: Option<&HostScreenAxTarget>,
    _text: &str,
    _replace: bool,
) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "ax_unsupported",
        "Background accessibility is unavailable on Linux in this build",
    ))
}

pub fn focus_app(
    _app: Option<&str>,
    _bundle_id: Option<&str>,
    _pid: Option<u32>,
) -> Result<(), CoreError> {
    Err(CoreError::unavailable(
        "ax_unsupported",
        "App activation is unavailable on Linux in this build",
    ))
}

pub fn list_ax_items(
    _app: Option<&str>,
    _bundle_id: Option<&str>,
    _pid: Option<u32>,
    _max_items: usize,
) -> Result<Vec<AxListItem>, CoreError> {
    Ok(Vec::new())
}

pub fn list_running_apps() -> Result<Vec<(String, Option<String>, u32)>, CoreError> {
    Ok(Vec::new())
}
