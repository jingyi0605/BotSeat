//! Controlled X11 UTF-8 clipboard service (`xclip` when X11 display is live) with 4 MiB ceiling
//! and control-lease verification (`FP-052`).

use std::collections::HashMap;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use botseat_core::CoreError;
use serde::{Deserialize, Serialize};

use crate::screen::broker::binary_exists;
use crate::screen::control_store::ComputerControlStore;

/// Maximum clipboard text payload (4 MiB).
pub const CLIPBOARD_MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardRequest {
    pub operation: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub control_id: Option<String>,
    #[serde(default)]
    pub generation: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardResponse {
    pub operation: String,
    pub text: String,
    pub selection_owner_alive: bool,
}

#[derive(Default)]
pub struct ClipboardStore {
    buffers: Mutex<HashMap<String, String>>,
}

impl ClipboardStore {
    pub fn handle(
        &self,
        bot_id: &str,
        req: &ClipboardRequest,
        control_store: &ComputerControlStore,
        display: Option<&str>,
    ) -> Result<ClipboardResponse, CoreError> {
        if !matches!(req.operation.as_str(), "paste" | "copy" | "cut") {
            return Err(CoreError::validation(
                "invalid_clipboard_operation",
                format!(
                    "Unsupported clipboard operation '{}'; expected paste, copy, or cut",
                    req.operation
                ),
            ));
        }

        if !control_store.viewer_may_input(bot_id, req.control_id.as_deref(), req.generation) {
            let current = control_store.current_session(bot_id);
            return Err(CoreError::stale_control_generation(
                req.generation.unwrap_or(0),
                current.generation,
            ));
        }

        control_store.touch_human_activity(bot_id);

        let use_xclip = display.is_some() && binary_exists("xclip");
        let mut bufs = self.buffers.lock().expect("clipboard mutex poisoned");
        match req.operation.as_str() {
            "paste" => {
                let text = req.text.as_deref().unwrap_or_default();
                if text.len() > CLIPBOARD_MAX_BYTES {
                    return Err(CoreError::validation(
                        "clipboard_payload_too_large",
                        format!(
                            "Clipboard text {} bytes exceeds 4 MiB limit ({CLIPBOARD_MAX_BYTES} bytes)",
                            text.len()
                        ),
                    ));
                }
                if use_xclip && let Some(disp) = display {
                    write_xclip(disp, text)?;
                }
                bufs.insert(bot_id.to_owned(), text.to_owned());
                Ok(ClipboardResponse {
                    operation: "paste".to_owned(),
                    text: text.to_owned(),
                    selection_owner_alive: true,
                })
            }
            "copy" => {
                let text = if use_xclip && let Some(disp) = display {
                    read_xclip(disp)
                        .ok()
                        .filter(|s| !s.is_empty())
                        .or_else(|| bufs.get(bot_id).cloned())
                        .unwrap_or_default()
                } else {
                    bufs.get(bot_id).cloned().unwrap_or_default()
                };
                Ok(ClipboardResponse {
                    operation: "copy".to_owned(),
                    text,
                    selection_owner_alive: true,
                })
            }
            "cut" => {
                let text = if use_xclip && let Some(disp) = display {
                    let existing = read_xclip(disp)
                        .ok()
                        .filter(|s| !s.is_empty())
                        .or_else(|| bufs.remove(bot_id))
                        .unwrap_or_default();
                    let _ = write_xclip(disp, "");
                    bufs.remove(bot_id);
                    existing
                } else {
                    bufs.remove(bot_id).unwrap_or_default()
                };
                Ok(ClipboardResponse {
                    operation: "cut".to_owned(),
                    text,
                    selection_owner_alive: true,
                })
            }
            _ => unreachable!(),
        }
    }
}

fn write_xclip(display: &str, text: &str) -> Result<(), CoreError> {
    let mut child = Command::new("xclip")
        .env("DISPLAY", display)
        .args(["-selection", "clipboard", "-in"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            CoreError::unavailable(
                "xclip_write_failed",
                format!("Failed to launch xclip on {display}: {e}"),
            )
        })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes()).map_err(|e| {
            CoreError::unavailable(
                "xclip_write_failed",
                format!("xclip stdin write failed: {e}"),
            )
        })?;
    }
    // Note: xclip forks to own the X11 selection; wait for parent exit cleanly.
    let _ = child.wait();
    Ok(())
}

fn read_xclip(display: &str) -> Result<String, CoreError> {
    let out = Command::new("xclip")
        .env("DISPLAY", display)
        .args(["-selection", "clipboard", "-out"])
        .output()
        .map_err(|e| {
            CoreError::unavailable(
                "xclip_read_failed",
                format!("Failed to read xclip on {display}: {e}"),
            )
        })?;
    if !out.status.success() {
        return Err(CoreError::unavailable(
            "xclip_read_failed",
            "xclip clipboard selection empty or unavailable",
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
