//! Graphical screen action execution (`move`, `drag`, `type`, `click`, `key`, `scroll`,
//! `open_app`, `wait`) via real `xdotool` with guaranteed modifier/button key-release guard
//! preventing stuck keys (`FP-051`).

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use botseat_core::CoreError;
use serde::{Deserialize, Serialize};

use crate::screen::broker::binary_exists;
use crate::screen::control_store::ComputerControlStore;

/// Modifier keys & mouse buttons always released on interrupt (`finally` guard).
pub const ALL_GUARD_KEYS: &[&str] = &[
    "Shift_L",
    "Shift_R",
    "Control_L",
    "Control_R",
    "Alt_L",
    "Alt_R",
    "Super_L",
    "Super_R",
];
pub const ALL_GUARD_MOUSE_BUTTONS: &[u8] = &[1, 2, 3];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlCredential {
    pub control_id: String,
    pub generation: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenActionRequest {
    pub action: String,
    #[serde(default)]
    pub x: Option<i32>,
    #[serde(default)]
    pub y: Option<i32>,
    #[serde(default)]
    pub to_x: Option<i32>,
    #[serde(default)]
    pub to_y: Option<i32>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub button: Option<u8>,
    #[serde(default)]
    pub delta_y: Option<i32>,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub wait_ms: Option<u64>,
    #[serde(default)]
    pub control: Option<ControlCredential>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenActionResult {
    pub ok: bool,
    pub action: String,
    pub keys_released_on_interrupt: bool,
    pub executed_on_x11: bool,
}

/// RAII drop guard ensuring all pressed keys & mouse buttons are released whenever an Agent
/// graphical operation is aborted by human takeover or cancellation.
pub struct KeyReleaseGuard {
    interrupted: Arc<AtomicBool>,
    release_log: Arc<Mutex<Vec<String>>>,
    display: Option<String>,
    released: bool,
}

impl KeyReleaseGuard {
    pub fn new(
        interrupted: Arc<AtomicBool>,
        release_log: Arc<Mutex<Vec<String>>>,
        display: Option<String>,
    ) -> Self {
        Self {
            interrupted,
            release_log,
            display,
            released: false,
        }
    }

    pub fn release_all_now(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let run_xdotool = self.display.is_some() && binary_exists("xdotool");
        if let Ok(mut log) = self.release_log.lock() {
            for key in ALL_GUARD_KEYS {
                log.push(format!("keyup:{key}"));
                if run_xdotool && let Some(disp) = self.display.as_deref() {
                    let _ = Command::new("xdotool")
                        .env("DISPLAY", disp)
                        .args(["keyup", key])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }
            for btn in ALL_GUARD_MOUSE_BUTTONS {
                log.push(format!("mouseup:{btn}"));
                if run_xdotool && let Some(disp) = self.display.as_deref() {
                    let _ = Command::new("xdotool")
                        .env("DISPLAY", disp)
                        .args(["mouseup", &btn.to_string()])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }
        }
    }
}

impl Drop for KeyReleaseGuard {
    fn drop(&mut self) {
        if self.interrupted.load(Ordering::SeqCst) {
            self.release_all_now();
        }
    }
}

/// Validate and execute a graphical action against the screen control lease.
/// When `display` is `Some(disp)` (a live X11 screen is active), dispatches real `xdotool` commands.
pub fn execute_screen_action(
    bot_id: &str,
    req: &ScreenActionRequest,
    control_store: &ComputerControlStore,
    display: Option<&str>,
    interrupted: Arc<AtomicBool>,
    release_log: Arc<Mutex<Vec<String>>>,
) -> Result<ScreenActionResult, CoreError> {
    if !matches!(
        req.action.as_str(),
        "move" | "drag" | "type" | "click" | "key" | "scroll" | "open_app" | "wait"
    ) {
        return Err(CoreError::validation(
            "invalid_screen_action",
            format!("Unsupported screen action '{}'", req.action),
        ));
    }

    if let Some(cred) = &req.control {
        if !control_store.viewer_may_input(bot_id, Some(&cred.control_id), Some(cred.generation)) {
            let current = control_store.current_session(bot_id);
            return Err(CoreError::stale_control_generation(
                cred.generation,
                current.generation,
            ));
        }
        control_store.touch_human_activity(bot_id);
    } else if !control_store.agent_may_input(bot_id) {
        return Err(CoreError::conflict(
            "screen_controlled_by_human",
            "Agent graphical input rejected while human viewer holds control",
        ));
    }

    let mut guard = KeyReleaseGuard::new(
        Arc::clone(&interrupted),
        release_log,
        display.map(str::to_owned),
    );
    if interrupted.load(Ordering::SeqCst) {
        guard.release_all_now();
        return Ok(ScreenActionResult {
            ok: false,
            action: req.action.clone(),
            keys_released_on_interrupt: true,
            executed_on_x11: false,
        });
    }

    let mut executed_on_x11 = false;
    if let Some(disp) = display {
        run_x11_action(disp, req)?;
        executed_on_x11 = true;
    }

    if interrupted.load(Ordering::SeqCst) {
        guard.release_all_now();
        return Ok(ScreenActionResult {
            ok: false,
            action: req.action.clone(),
            keys_released_on_interrupt: true,
            executed_on_x11,
        });
    }

    Ok(ScreenActionResult {
        ok: true,
        action: req.action.clone(),
        keys_released_on_interrupt: false,
        executed_on_x11,
    })
}

fn run_x11_action(display: &str, req: &ScreenActionRequest) -> Result<(), CoreError> {
    if req.action == "wait" {
        let ms = req.wait_ms.unwrap_or(100).min(10_000);
        std::thread::sleep(Duration::from_millis(ms));
        return Ok(());
    }

    if req.action == "open_app" {
        let app = req
            .app
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| CoreError::validation("missing_app", "open_app requires 'app'"))?;
        Command::new(app)
            .env("DISPLAY", display)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                CoreError::unavailable(
                    "open_app_failed",
                    format!("Failed to launch '{app}' on {display}: {e}"),
                )
            })?;
        return Ok(());
    }

    if !binary_exists("xdotool") {
        return Err(CoreError::unavailable(
            "xdotool_missing",
            "xdotool is required to execute graphical actions on live X11 display",
        ));
    }

    let mut args: Vec<String> = Vec::new();
    match req.action.as_str() {
        "move" => {
            let x = req.x.unwrap_or(0).max(0);
            let y = req.y.unwrap_or(0).max(0);
            args.extend([
                "mousemove".into(),
                "--sync".into(),
                x.to_string(),
                y.to_string(),
            ]);
        }
        "click" => {
            let btn = req.button.unwrap_or(1).clamp(1, 5);
            if let (Some(x), Some(y)) = (req.x, req.y) {
                args.extend([
                    "mousemove".into(),
                    "--sync".into(),
                    x.max(0).to_string(),
                    y.max(0).to_string(),
                ]);
            }
            args.extend(["click".into(), btn.to_string()]);
        }
        "drag" => {
            let btn = req.button.unwrap_or(1).clamp(1, 3);
            let fx = req.x.unwrap_or(0).max(0);
            let fy = req.y.unwrap_or(0).max(0);
            let tx = req.to_x.unwrap_or(fx).max(0);
            let ty = req.to_y.unwrap_or(fy).max(0);
            args.extend([
                "mousemove".into(),
                "--sync".into(),
                fx.to_string(),
                fy.to_string(),
                "mousedown".into(),
                btn.to_string(),
                "mousemove".into(),
                "--sync".into(),
                tx.to_string(),
                ty.to_string(),
                "mouseup".into(),
                btn.to_string(),
            ]);
        }
        "type" => {
            let text = req.text.as_deref().unwrap_or_default();
            args.extend([
                "type".into(),
                "--delay".into(),
                "12".into(),
                "--".into(),
                text.to_owned(),
            ]);
        }
        "key" => {
            let key = req
                .key
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| CoreError::validation("missing_key", "key action requires 'key'"))?;
            args.extend(["key".into(), "--".into(), key.to_owned()]);
        }
        "scroll" => {
            let delta = req.delta_y.unwrap_or(1);
            let btn = if delta >= 0 { "5" } else { "4" };
            let repeat = delta.unsigned_abs().clamp(1, 20);
            args.extend([
                "click".into(),
                "--repeat".into(),
                repeat.to_string(),
                btn.into(),
            ]);
        }
        _ => unreachable!(),
    }

    let output = Command::new("xdotool")
        .env("DISPLAY", display)
        .args(&args)
        .output()
        .map_err(|e| {
            CoreError::unavailable(
                "xdotool_exec_failed",
                format!("Failed to invoke xdotool on {display}: {e}"),
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CoreError::unavailable(
            "xdotool_failed",
            format!("xdotool {:?} on {display} failed: {stderr}", args),
        ));
    }
    Ok(())
}
