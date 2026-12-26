//! Capture-proof local screen control overlay windows (`FP-090`):
//! - `host-screen-border`: click-through full-display glowing control border (`NSWindowSharingNone` / `WDA_EXCLUDEFROMCAPTURE`)
//! - `host-screen-overlay`: top-center interactive status pill with `Esc × 2` hint and Stop / Resume buttons.

use std::sync::Mutex;

use botseat_core::host_bridge::ScreenSessionState;
use serde::Serialize;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Position, Size, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};

use crate::overlay_panel::build_overlay_panel_window;
use crate::prefs::PrefsStore;
use crate::window::{
    DisplayRect, HOST_SCREEN_BORDER_LABEL, HOST_SCREEN_OVERLAY_LABEL,
    configure_overlay_panel_window, query_monitor_work_areas, set_window_capture_excluded,
};

const PILL_WIDTH: f64 = 460.0;
const PILL_HEIGHT: f64 = 58.0;
const PILL_TOP_MARGIN: f64 = 10.0;

pub const EVENT_OVERLAY_STATE: &str = "host-screen-overlay:state";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenOverlayPayload {
    pub state: &'static str,
    pub locale: String,
    pub mode: &'static str,
}

struct OverlayInner {
    state: ScreenSessionState,
    display_bounds: Option<DisplayRect>,
}

pub struct ScreenControlOverlayManager {
    app: AppHandle,
    inner: Mutex<OverlayInner>,
}

impl ScreenControlOverlayManager {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app,
            inner: Mutex::new(OverlayInner {
                state: ScreenSessionState::Idle,
                display_bounds: None,
            }),
        }
    }

    pub fn update_state(&self, state: ScreenSessionState, display_bounds: Option<DisplayRect>) {
        {
            if let Ok(mut g) = self.inner.lock() {
                g.state = state;
                if display_bounds.is_some() {
                    g.display_bounds = display_bounds;
                }
            }
        }

        if state == ScreenSessionState::Idle {
            self.hide_all();
            return;
        }

        let bounds = self.resolved_bounds();
        self.sync_border_window(state, bounds);
        self.sync_pill_window(state, bounds);
    }

    pub fn on_overlay_ready(&self) {
        let (state, bounds) = {
            let g = self.inner.lock().ok();
            let st = g
                .as_ref()
                .map(|x| x.state)
                .unwrap_or(ScreenSessionState::Idle);
            (st, self.resolved_bounds())
        };
        if state == ScreenSessionState::Idle {
            self.hide_all();
        } else {
            self.push_state_to_windows(state);
            self.sync_pill_window(state, bounds);
            self.sync_border_window(state, bounds);
        }
    }

    pub fn hide_all(&self) {
        self.push_state_to_windows(ScreenSessionState::Idle);
        for label in [HOST_SCREEN_OVERLAY_LABEL, HOST_SCREEN_BORDER_LABEL] {
            if let Some(win) = self.app.get_webview_window(label) {
                let _ = win.hide();
            }
        }
    }

    fn current_locale(&self) -> String {
        self.app
            .try_state::<PrefsStore>()
            .map(|p| p.get().locale)
            .unwrap_or_else(|| "zh-CN".to_owned())
    }

    fn resolved_bounds(&self) -> DisplayRect {
        if let Ok(g) = self.inner.lock()
            && let Some(b) = g.display_bounds
        {
            return b;
        }
        let (_, primary) = query_monitor_work_areas(&self.app);
        primary
    }

    fn state_str(state: ScreenSessionState) -> &'static str {
        match state {
            ScreenSessionState::Idle => "idle",
            ScreenSessionState::Active => "active",
            ScreenSessionState::Stopped => "stopped",
        }
    }

    fn push_state_to_windows(&self, state: ScreenSessionState) {
        let locale = self.current_locale();
        let st = Self::state_str(state);
        if let Some(win) = self.app.get_webview_window(HOST_SCREEN_OVERLAY_LABEL) {
            let _ = win.emit(
                EVENT_OVERLAY_STATE,
                ScreenOverlayPayload {
                    state: st,
                    locale: locale.clone(),
                    mode: "pill",
                },
            );
        }
        if let Some(win) = self.app.get_webview_window(HOST_SCREEN_BORDER_LABEL) {
            let _ = win.emit(
                EVENT_OVERLAY_STATE,
                ScreenOverlayPayload {
                    state: st,
                    locale,
                    mode: "border",
                },
            );
        }
    }

    fn sync_pill_window(&self, state: ScreenSessionState, bounds: DisplayRect) {
        let win = match self.ensure_pill_window(bounds) {
            Ok(w) => w,
            Err(err) => {
                tracing::warn!("Failed creating host screen overlay pill: {err}");
                return;
            }
        };
        let x = bounds.x as f64 + ((bounds.width as f64 - PILL_WIDTH) / 2.0).max(0.0);
        let y = bounds.y as f64 + PILL_TOP_MARGIN;
        let _ = win.set_position(Position::Logical(LogicalPosition::new(x, y)));
        let _ = win.set_size(Size::Logical(LogicalSize::new(PILL_WIDTH, PILL_HEIGHT)));
        set_window_capture_excluded(&win, true);
        self.push_state_to_windows(state);
        let _ = win.show();
    }

    fn sync_border_window(&self, state: ScreenSessionState, bounds: DisplayRect) {
        let win = match self.ensure_border_window(bounds) {
            Ok(w) => w,
            Err(err) => {
                tracing::warn!("Failed creating host screen capture-proof border: {err}");
                return;
            }
        };
        let _ = win.set_position(Position::Logical(LogicalPosition::new(
            bounds.x as f64,
            bounds.y as f64,
        )));
        let _ = win.set_size(Size::Logical(LogicalSize::new(
            bounds.width.max(320) as f64,
            bounds.height.max(240) as f64,
        )));
        let _ = win.set_ignore_cursor_events(true);
        set_window_capture_excluded(&win, true);
        self.push_state_to_windows(state);
        let _ = win.show();
    }

    fn ensure_pill_window(&self, bounds: DisplayRect) -> Result<WebviewWindow, String> {
        if let Some(existing) = self.app.get_webview_window(HOST_SCREEN_OVERLAY_LABEL) {
            return Ok(existing);
        }
        let x = bounds.x as f64 + ((bounds.width as f64 - PILL_WIDTH) / 2.0).max(0.0);
        let y = bounds.y as f64 + PILL_TOP_MARGIN;
        let win = build_overlay_panel_window(&self.app, move |app| {
            WebviewWindowBuilder::new(
                app,
                HOST_SCREEN_OVERLAY_LABEL,
                WebviewUrl::App("screen-control-overlay.html".into()),
            )
            .title("BotSeat Screen Control")
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .resizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .visible(false)
            .focused(false)
            .position(x, y)
            .inner_size(PILL_WIDTH, PILL_HEIGHT)
            .build()
        })
        .map_err(|e| e.to_string())?;

        configure_overlay_panel_window(&win, false);
        set_window_capture_excluded(&win, true);
        Ok(win)
    }

    fn ensure_border_window(&self, bounds: DisplayRect) -> Result<WebviewWindow, String> {
        if let Some(existing) = self.app.get_webview_window(HOST_SCREEN_BORDER_LABEL) {
            return Ok(existing);
        }
        let win = build_overlay_panel_window(&self.app, move |app| {
            WebviewWindowBuilder::new(
                app,
                HOST_SCREEN_BORDER_LABEL,
                WebviewUrl::App("screen-control-overlay.html?mode=border".into()),
            )
            .title("BotSeat Screen Control Border")
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .resizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .visible(false)
            .focused(false)
            .position(bounds.x as f64, bounds.y as f64)
            .inner_size(bounds.width.max(320) as f64, bounds.height.max(240) as f64)
            .build()
        })
        .map_err(|e| e.to_string())?;

        configure_overlay_panel_window(&win, false);
        let _ = win.set_ignore_cursor_events(true);
        set_window_capture_excluded(&win, true);
        Ok(win)
    }
}
