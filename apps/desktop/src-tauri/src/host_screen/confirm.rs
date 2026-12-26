//! Capture-proof always-on-top countdown confirmation window (`FP-090`).
//!
//! Strictly Fail-Closed: any window close, cancel button, Escape key, cancel token,
//! or countdown timeout resolves to `ConfirmDecision::Cancelled` / `Timeout`.

use std::sync::Mutex;

use async_trait::async_trait;
use botseat_host_bridge::screen::{ConfirmDecision, ConfirmPrompt, ConfirmResponder};
use chrono::Utc;
use serde::Serialize;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Position, Size, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::overlay_panel::build_overlay_panel_window;
use crate::prefs::PrefsStore;
use crate::window::{
    HOST_SCREEN_CONFIRM_LABEL, configure_overlay_panel_window, query_monitor_work_areas,
    set_window_capture_excluded,
};

const CONFIRM_WIDTH: f64 = 420.0;
const CONFIRM_HEIGHT: f64 = 264.0;

pub const EVENT_CONFIRM_REQUEST: &str = "host-screen-confirm:request";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenConfirmWindowPayload {
    pub request_id: String,
    pub category: String,
    pub reason: String,
    pub target_summary: String,
    pub timeout_ms: u64,
    pub deadline_at: i64,
    pub locale: String,
}

struct ActivePrompt {
    payload: ScreenConfirmWindowPayload,
    tx: oneshot::Sender<ConfirmDecision>,
}

pub struct DesktopConfirmResponder {
    app: AppHandle,
    active: Mutex<Option<ActivePrompt>>,
}

impl DesktopConfirmResponder {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app,
            active: Mutex::new(None),
        }
    }

    pub fn on_window_ready(&self) {
        let payload = self
            .active
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|a| a.payload.clone()));
        if let Some(win) = self.app.get_webview_window(HOST_SCREEN_CONFIRM_LABEL) {
            let _ = win.emit(EVENT_CONFIRM_REQUEST, payload.clone());
            if payload.is_some() {
                let _ = win.show();
            }
        }
    }

    pub fn respond(&self, request_id: &str, confirmed: bool) -> bool {
        let taken = {
            let Ok(mut g) = self.active.lock() else {
                return false;
            };
            if g.as_ref()
                .is_some_and(|a| a.payload.request_id == request_id)
            {
                g.take()
            } else {
                None
            }
        };
        if let Some(prompt) = taken {
            self.hide_window();
            let _ = prompt.tx.send(if confirmed {
                ConfirmDecision::Confirmed
            } else {
                ConfirmDecision::Cancelled
            });
            true
        } else {
            false
        }
    }

    pub fn cancel_active(&self) {
        let taken = self.active.lock().ok().and_then(|mut g| g.take());
        self.hide_window();
        if let Some(prompt) = taken {
            let _ = prompt.tx.send(ConfirmDecision::Cancelled);
        }
    }

    fn hide_window(&self) {
        if let Some(win) = self.app.get_webview_window(HOST_SCREEN_CONFIRM_LABEL) {
            let _ = win.emit(
                EVENT_CONFIRM_REQUEST,
                Option::<ScreenConfirmWindowPayload>::None,
            );
            let _ = win.hide();
        }
    }

    fn ensure_window(&self) -> Result<WebviewWindow, String> {
        if let Some(existing) = self.app.get_webview_window(HOST_SCREEN_CONFIRM_LABEL) {
            return Ok(existing);
        }
        let (_, primary) = query_monitor_work_areas(&self.app);
        let x = primary.x as f64 + ((primary.width as f64 - CONFIRM_WIDTH) / 2.0).max(0.0);
        let y = primary.y as f64 + ((primary.height as f64 - CONFIRM_HEIGHT) / 2.0).max(0.0);

        let win = build_overlay_panel_window(&self.app, move |app| {
            WebviewWindowBuilder::new(
                app,
                HOST_SCREEN_CONFIRM_LABEL,
                WebviewUrl::App("screen-control-confirm.html".into()),
            )
            .title("BotSeat Action Confirmation")
            .decorations(false)
            .transparent(true)
            .shadow(true)
            .resizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .visible(false)
            .focused(true)
            .position(x, y)
            .inner_size(CONFIRM_WIDTH, CONFIRM_HEIGHT)
            .build()
        })
        .map_err(|e| e.to_string())?;

        configure_overlay_panel_window(&win, true);
        set_window_capture_excluded(&win, true);
        Ok(win)
    }

    fn show_payload(&self, payload: &ScreenConfirmWindowPayload) -> Result<(), String> {
        let win = self.ensure_window()?;
        let (_, primary) = query_monitor_work_areas(&self.app);
        let x = primary.x as f64 + ((primary.width as f64 - CONFIRM_WIDTH) / 2.0).max(0.0);
        let y = primary.y as f64 + ((primary.height as f64 - CONFIRM_HEIGHT) / 2.0).max(0.0);
        let _ = win.set_position(Position::Logical(LogicalPosition::new(x, y)));
        let _ = win.set_size(Size::Logical(LogicalSize::new(
            CONFIRM_WIDTH,
            CONFIRM_HEIGHT,
        )));
        set_window_capture_excluded(&win, true);
        let _ = win.emit(EVENT_CONFIRM_REQUEST, Some(payload));
        let _ = win.show();
        let _ = win.set_focus();
        Ok(())
    }
}

#[async_trait]
impl ConfirmResponder for DesktopConfirmResponder {
    async fn prompt(&self, prompt: ConfirmPrompt, cancel: CancellationToken) -> ConfirmDecision {
        if cancel.is_cancelled() {
            return ConfirmDecision::Cancelled;
        }

        let locale = self
            .app
            .try_state::<PrefsStore>()
            .map(|p| p.get().locale)
            .unwrap_or_else(|| "zh-CN".to_owned());

        let deadline_at = Utc::now().timestamp_millis() + prompt.timeout_ms as i64;
        let payload = ScreenConfirmWindowPayload {
            request_id: prompt.call_id.clone(),
            category: prompt.category.as_str().to_owned(),
            reason: prompt.reason.clone(),
            target_summary: prompt.target_summary.clone(),
            timeout_ms: prompt.timeout_ms,
            deadline_at,
            locale,
        };

        let (tx, rx) = oneshot::channel();
        {
            let Ok(mut g) = self.active.lock() else {
                return ConfirmDecision::Cancelled;
            };
            if let Some(prev) = g.take() {
                let _ = prev.tx.send(ConfirmDecision::Cancelled);
            }
            *g = Some(ActivePrompt {
                payload: payload.clone(),
                tx,
            });
        }

        if let Err(err) = self.show_payload(&payload) {
            tracing::warn!(
                "Failed displaying host screen confirmation window (Fail-Closed): {err}"
            );
            self.cancel_active();
            return ConfirmDecision::Cancelled;
        }

        let decision = tokio::select! {
            biased;
            _ = cancel.cancelled() => ConfirmDecision::Cancelled,
            res = rx => res.unwrap_or(ConfirmDecision::Cancelled),
        };

        // Ensure stale slot is always cleared & hidden on exit
        let is_same = self.active.lock().ok().is_some_and(|g| {
            g.as_ref()
                .is_some_and(|a| a.payload.request_id == prompt.call_id)
        });
        if is_same {
            self.cancel_active();
        }
        decision
    }
}
