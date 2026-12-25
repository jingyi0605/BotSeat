//! Graphical screen action execution (`move`, `drag`, `type`, `click`, `key`, `scroll`,
//! `open_app`, `wait`) via real `xdotool` with guaranteed modifier/button key-release guard
//! preventing stuck keys (`FP-051`).

use std::io::Write;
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
    pub keys: Option<Vec<String>>,
    #[serde(default)]
    pub button: Option<u8>,
    #[serde(default)]
    pub count: Option<u8>,
    #[serde(default)]
    pub double: Option<bool>,
    #[serde(default)]
    pub delta_y: Option<i32>,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub amount: Option<u32>,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default, alias = "durationMs", alias = "ms")]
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
        "screenshot" | "move" | "drag" | "type" | "click" | "key" | "scroll" | "open_app" | "wait"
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
    if req.action == "screenshot" {
        return Ok(());
    }

    if req.action == "wait" {
        let ms = req.wait_ms.unwrap_or(100).min(10_000);
        std::thread::sleep(Duration::from_millis(ms));
        return Ok(());
    }

    if req.action == "open_app" {
        let app = req
            .app
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| CoreError::validation("missing_app", "open_app requires 'app'"))?;
        let managed = matches!(
            app,
            "chromium" | "thunar" | "terminal" | "editor" | "writer" | "calc" | "impress" | "draw"
        );
        let mut cmd = if managed && binary_exists("botseat-screen-launch") {
            let mut c = Command::new("botseat-screen-launch");
            c.arg(app);
            c
        } else {
            Command::new(app)
        };
        cmd.env("DISPLAY", display)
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

    // For non-ASCII / Unicode text (e.g. Chinese), paste via X11 clipboard + Ctrl+v so
    // characters are never dropped or mangled by X11 keymap translation.
    if req.action == "type" {
        let text = req.text.as_deref().unwrap_or_default();
        if text.is_empty() {
            return Ok(());
        }
        if !text.is_ascii() && binary_exists("xclip") {
            let mut clip = Command::new("xclip")
                .env("DISPLAY", display)
                .args(["-selection", "clipboard", "-in"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| {
                    CoreError::unavailable(
                        "xclip_exec_failed",
                        format!("Failed to launch xclip for Unicode typing: {e}"),
                    )
                })?;
            if let Some(mut stdin) = clip.stdin.take()
                && let Err(e) = stdin.write_all(text.as_bytes())
            {
                drop(stdin);
                let _ = clip.kill();
                let _ = clip.wait();
                clear_x11_clipboard(display);
                return Err(CoreError::unavailable(
                    "xclip_write_failed",
                    format!("Failed writing Unicode text to xclip: {e}"),
                ));
            }
            let clip_status = match clip.wait() {
                Ok(st) => st,
                Err(e) => {
                    clear_x11_clipboard(display);
                    return Err(CoreError::unavailable(
                        "xclip_wait_failed",
                        format!("Failed waiting for xclip on {display}: {e}"),
                    ));
                }
            };
            if !clip_status.success() {
                clear_x11_clipboard(display);
                return Err(CoreError::unavailable(
                    "xclip_failed",
                    format!(
                        "xclip failed loading clipboard on {display} (exit {:?})",
                        clip_status.code()
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(30));
            let paste = Command::new("xdotool")
                .env("DISPLAY", display)
                .args(["key", "--clearmodifiers", "ctrl+v"])
                .output();
            // Always clear X11 clipboard immediately after pasting so credentials never linger.
            std::thread::sleep(Duration::from_millis(30));
            clear_x11_clipboard(display);
            let paste = paste.map_err(|e| {
                CoreError::unavailable(
                    "xdotool_exec_failed",
                    format!("Failed to paste Unicode text on {display}: {e}"),
                )
            })?;
            if !paste.status.success() {
                return Err(CoreError::unavailable(
                    "xdotool_failed",
                    format!(
                        "xdotool clipboard paste on {display} failed (exit {:?})",
                        paste.status.code()
                    ),
                ));
            }
            return Ok(());
        }

        // Feed text over stdin (`--file -`) so typed text/secrets NEVER appear in `/proc/<pid>/cmdline` argv.
        let mut child = Command::new("xdotool")
            .env("DISPLAY", display)
            .args(["type", "--clearmodifiers", "--delay", "12", "--file", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                CoreError::unavailable(
                    "xdotool_exec_failed",
                    format!("Failed to invoke xdotool type on {display}: {e}"),
                )
            })?;
        if let Some(mut stdin) = child.stdin.take()
            && let Err(e) = stdin.write_all(text.as_bytes())
        {
            drop(stdin);
            let _ = child.kill();
            let _ = child.wait();
            return Err(CoreError::unavailable(
                "xdotool_stdin_failed",
                format!("Failed writing text to xdotool stdin on {display}: {e}"),
            ));
        }
        let status = child.wait().map_err(|e| {
            CoreError::unavailable(
                "xdotool_exec_failed",
                format!("Failed waiting for xdotool type on {display}: {e}"),
            )
        })?;
        if !status.success() {
            return Err(CoreError::unavailable(
                "xdotool_failed",
                format!(
                    "xdotool type on {display} failed (exit {:?})",
                    status.code()
                ),
            ));
        }
        return Ok(());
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
            let repeat = req
                .count
                .unwrap_or_else(|| if req.double == Some(true) { 2 } else { 1 })
                .clamp(1, 3);
            if let (Some(x), Some(y)) = (req.x, req.y) {
                args.extend([
                    "mousemove".into(),
                    "--sync".into(),
                    x.max(0).to_string(),
                    y.max(0).to_string(),
                ]);
            }
            args.extend([
                "click".into(),
                "--repeat".into(),
                repeat.to_string(),
                "--delay".into(),
                "40".into(),
                btn.to_string(),
            ]);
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
        "type" => unreachable!("type action handled above via stdin/xclip"),
        "key" => {
            let key_list: Vec<String> = if let Some(keys) = req.keys.as_ref()
                && !keys.is_empty()
            {
                keys.iter()
                    .map(|k| k.trim().to_owned())
                    .filter(|k| !k.is_empty())
                    .collect()
            } else if let Some(k) = req.key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                vec![k.to_owned()]
            } else {
                return Err(CoreError::validation(
                    "missing_key",
                    "key action requires 'key' or 'keys'",
                ));
            };
            args.push("key".into());
            args.push("--".into());
            args.extend(key_list);
        }
        "scroll" => {
            let (btn, repeat) = if let Some(dir) = req.direction.as_deref() {
                let b = match dir.trim().to_ascii_lowercase().as_str() {
                    "up" => "4",
                    "down" => "5",
                    "left" => "6",
                    "right" => "7",
                    _ => "5",
                };
                let r = req.amount.unwrap_or(3).clamp(1, 20);
                (b, r)
            } else {
                let delta = req.delta_y.unwrap_or(1);
                let b = if delta >= 0 { "5" } else { "4" };
                let r = delta.unsigned_abs().clamp(1, 20);
                (b, r)
            };
            if let (Some(x), Some(y)) = (req.x, req.y) {
                args.extend([
                    "mousemove".into(),
                    "--sync".into(),
                    x.max(0).to_string(),
                    y.max(0).to_string(),
                ]);
            }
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
        return Err(CoreError::unavailable(
            "xdotool_failed",
            format!(
                "xdotool action '{}' on {display} failed (exit {:?})",
                req.action,
                output.status.code()
            ),
        ));
    }
    Ok(())
}

/// Clear X11 clipboard and primary selections so pasted text/credentials never linger.
fn clear_x11_clipboard(display: &str) {
    for selection in ["clipboard", "primary"] {
        if let Ok(mut child) = Command::new("xclip")
            .env("DISPLAY", display)
            .args(["-selection", selection, "-in"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            drop(child.stdin.take());
            let _ = child.wait();
        }
    }
}
