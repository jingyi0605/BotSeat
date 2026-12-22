use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State, WebviewWindow};
use tauri_plugin_notification::NotificationExt;

use crate::error::{DesktopError, DesktopResult};
use crate::window::{ensure_main_window, focus_main_window};

pub const NOTIFICATION_THROTTLE_WINDOW: Duration = Duration::from_secs(5);
pub const NOTIFICATION_CLICK_EVENT: &str = "notification:click";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationRequest {
    pub channel_id: String,
    pub message_id: Option<String>,
    pub thread_id: Option<String>,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub force_when_focused: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationDispatchResult {
    pub shown: bool,
    pub suppressed_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationClickPayload {
    pub channel_id: String,
    pub message_id: Option<String>,
    pub thread_id: Option<String>,
}

pub struct NotificationController {
    throttle_window: Duration,
    last_sent: Mutex<HashMap<String, Instant>>,
}

impl Default for NotificationController {
    fn default() -> Self {
        Self::new(NOTIFICATION_THROTTLE_WINDOW)
    }
}

impl NotificationController {
    pub fn new(throttle_window: Duration) -> Self {
        Self {
            throttle_window,
            last_sent: Mutex::new(HashMap::new()),
        }
    }

    /// Evaluates focus state and per-channel 5-second throttle at `now`.
    pub fn try_acquire_slot(
        &self,
        channel_id: &str,
        window_focused: bool,
        force_when_focused: bool,
        now: Instant,
    ) -> NotificationDispatchResult {
        if window_focused && !force_when_focused {
            return NotificationDispatchResult {
                shown: false,
                suppressed_reason: Some("window_focused".to_string()),
            };
        }

        let mut guard = match self.last_sent.lock() {
            Ok(g) => g,
            Err(_) => {
                return NotificationDispatchResult {
                    shown: false,
                    suppressed_reason: Some("lock_error".to_string()),
                };
            }
        };

        if let Some(prev) = guard.get(channel_id) {
            if now.saturating_duration_since(*prev) < self.throttle_window {
                return NotificationDispatchResult {
                    shown: false,
                    suppressed_reason: Some("throttled_5s".to_string()),
                };
            }
        }

        guard.insert(channel_id.to_string(), now);
        NotificationDispatchResult {
            shown: true,
            suppressed_reason: None,
        }
    }

    /// Rolls back a reserved throttle slot when the OS notification delivery fails
    /// so subsequent attempts are not erroneously throttled.
    pub fn release_slot(&self, channel_id: &str) {
        if let Ok(mut guard) = self.last_sent.lock() {
            guard.remove(channel_id);
        }
    }
}

#[tauri::command]
pub fn notification_show(
    app: AppHandle,
    window: WebviewWindow,
    controller: State<'_, NotificationController>,
    payload: NotificationRequest,
) -> DesktopResult<NotificationDispatchResult> {
    ensure_main_window(&window, "notification_show")?;

    let channel_id = payload.channel_id.trim();
    if channel_id.is_empty() || payload.title.trim().is_empty() {
        return Err(DesktopError::invalid_input(
            "Notification channelId and title are required",
        ));
    }

    let focused = window.is_focused().unwrap_or(false);
    let decision = controller.try_acquire_slot(
        channel_id,
        focused,
        payload.force_when_focused,
        Instant::now(),
    );

    if !decision.shown {
        return Ok(decision);
    }

    // Dispatch a genuine OS desktop notification via `tauri-plugin-notification`
    let mut builder = app
        .notification()
        .builder()
        .title(&payload.title)
        .body(&payload.body);

    if !channel_id.is_empty() {
        builder = builder.group(channel_id);
    }

    match builder.show() {
        Ok(()) => Ok(NotificationDispatchResult {
            shown: true,
            suppressed_reason: None,
        }),
        Err(err) => {
            controller.release_slot(channel_id);
            tracing::warn!(
                channel_id = %channel_id,
                error = %err,
                "OS desktop notification dispatch failed"
            );
            Ok(NotificationDispatchResult {
                shown: false,
                suppressed_reason: Some(format!("os_dispatch_failed:{err}")),
            })
        }
    }
}

#[tauri::command]
pub fn notification_route_click(
    app: AppHandle,
    window: WebviewWindow,
    payload: NotificationClickPayload,
) -> DesktopResult<()> {
    ensure_main_window(&window, "notification_route_click")?;
    focus_main_window(&app);
    let _ = app.emit(NOTIFICATION_CLICK_EVENT, payload);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_five_second_per_channel_throttle_and_focus_suppression() {
        let ctrl = NotificationController::default();
        let t0 = Instant::now();

        let focused = ctrl.try_acquire_slot("chan-1", true, false, t0);
        assert!(!focused.shown);
        assert_eq!(focused.suppressed_reason.as_deref(), Some("window_focused"));

        let first = ctrl.try_acquire_slot("chan-1", false, false, t0);
        assert!(first.shown);

        let second = ctrl.try_acquire_slot("chan-1", false, false, t0 + Duration::from_secs(3));
        assert!(!second.shown);
        assert_eq!(second.suppressed_reason.as_deref(), Some("throttled_5s"));

        let other = ctrl.try_acquire_slot("chan-2", false, false, t0 + Duration::from_secs(3));
        assert!(other.shown);

        let after = ctrl.try_acquire_slot("chan-1", false, false, t0 + Duration::from_secs(5));
        assert!(after.shown);
    }

    #[test]
    fn releases_throttle_slot_when_os_dispatch_fails() {
        let ctrl = NotificationController::default();
        let t0 = Instant::now();
        assert!(ctrl.try_acquire_slot("chan-err", false, false, t0).shown);
        ctrl.release_slot("chan-err");
        assert!(
            ctrl.try_acquire_slot("chan-err", false, false, t0 + Duration::from_secs(1))
                .shown
        );
    }
}
