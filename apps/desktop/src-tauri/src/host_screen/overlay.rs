//! Capture-proof local screen control overlay windows (`FP-090`):
//! - `host-screen-border`: click-through full-display glowing control border (`NSWindowSharingNone` / `WDA_EXCLUDEFROMCAPTURE`)
//! - `host-screen-overlay`: top-center interactive status pill with `Esc × 2` hint and Stop / Resume buttons.

use std::sync::Mutex;

use botseat_core::host_bridge::ScreenSessionState;
use serde::Serialize;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize,
    Position, Size, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayDisplayBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale_factor: f64,
    pub physical: bool,
}

impl OverlayDisplayBounds {
    pub fn logical(rect: DisplayRect) -> Self {
        Self {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            scale_factor: 1.0,
            physical: false,
        }
    }

    pub fn border_position(self) -> Position {
        if self.physical {
            Position::Physical(PhysicalPosition::new(self.x, self.y))
        } else {
            Position::Logical(LogicalPosition::new(self.x as f64, self.y as f64))
        }
    }

    pub fn border_size(self) -> Size {
        let w = self.width.max(320);
        let h = self.height.max(240);
        if self.physical {
            Size::Physical(PhysicalSize::new(w as u32, h as u32))
        } else {
            Size::Logical(LogicalSize::new(w as f64, h as f64))
        }
    }

    pub fn pill_position(self) -> Position {
        let scale = self.scale_factor.clamp(1.0, 4.0);
        if self.physical {
            let pill_phys_w = (PILL_WIDTH * scale).round();
            let x = self.x + (((self.width as f64 - pill_phys_w) / 2.0).max(0.0).round() as i32);
            let y = self.y + (PILL_TOP_MARGIN * scale).round() as i32;
            Position::Physical(PhysicalPosition::new(x, y))
        } else {
            let x = self.x as f64 + ((self.width as f64 - PILL_WIDTH) / 2.0).max(0.0);
            let y = self.y as f64 + PILL_TOP_MARGIN;
            Position::Logical(LogicalPosition::new(x, y))
        }
    }

    pub fn pill_size(self) -> Size {
        if self.physical {
            let scale = self.scale_factor.clamp(1.0, 4.0);
            Size::Physical(PhysicalSize::new(
                (PILL_WIDTH * scale).round() as u32,
                (PILL_HEIGHT * scale).round() as u32,
            ))
        } else {
            Size::Logical(LogicalSize::new(PILL_WIDTH, PILL_HEIGHT))
        }
    }

    /// Logical estimate used only for initial window creation before `set_position`/`set_size`.
    fn initial_logical_rect(self) -> (f64, f64, f64, f64) {
        let scale = if self.physical {
            self.scale_factor.clamp(1.0, 4.0)
        } else {
            1.0
        };
        (
            self.x as f64 / scale,
            self.y as f64 / scale,
            (self.width as f64 / scale).max(320.0),
            (self.height as f64 / scale).max(240.0),
        )
    }
}

struct OverlayInner {
    state: ScreenSessionState,
    display_bounds: Option<OverlayDisplayBounds>,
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

    pub fn update_state(
        &self,
        state: ScreenSessionState,
        display_bounds: Option<OverlayDisplayBounds>,
    ) {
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

    fn resolved_bounds(&self) -> OverlayDisplayBounds {
        if let Ok(g) = self.inner.lock()
            && let Some(b) = g.display_bounds
        {
            return b;
        }
        let (_, primary) = query_monitor_work_areas(&self.app);
        OverlayDisplayBounds::logical(primary)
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

    fn sync_pill_window(&self, state: ScreenSessionState, bounds: OverlayDisplayBounds) {
        let win = match self.ensure_pill_window(bounds) {
            Ok(w) => w,
            Err(err) => {
                tracing::warn!("Failed creating host screen overlay pill: {err}");
                return;
            }
        };
        let _ = win.set_position(bounds.pill_position());
        let _ = win.set_size(bounds.pill_size());
        set_window_capture_excluded(&win, true);
        self.push_state_to_windows(state);
        let _ = win.show();
    }

    fn sync_border_window(&self, state: ScreenSessionState, bounds: OverlayDisplayBounds) {
        let win = match self.ensure_border_window(bounds) {
            Ok(w) => w,
            Err(err) => {
                tracing::warn!("Failed creating host screen capture-proof border: {err}");
                return;
            }
        };
        let _ = win.set_position(bounds.border_position());
        let _ = win.set_size(bounds.border_size());
        let _ = win.set_ignore_cursor_events(true);
        set_window_capture_excluded(&win, true);
        self.push_state_to_windows(state);
        let _ = win.show();
    }

    fn ensure_pill_window(&self, bounds: OverlayDisplayBounds) -> Result<WebviewWindow, String> {
        if let Some(existing) = self.app.get_webview_window(HOST_SCREEN_OVERLAY_LABEL) {
            return Ok(existing);
        }
        let (lx, ly, lw, _) = bounds.initial_logical_rect();
        let x = lx + ((lw - PILL_WIDTH) / 2.0).max(0.0);
        let y = ly + PILL_TOP_MARGIN;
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

    fn ensure_border_window(&self, bounds: OverlayDisplayBounds) -> Result<WebviewWindow, String> {
        if let Some(existing) = self.app.get_webview_window(HOST_SCREEN_BORDER_LABEL) {
            return Ok(existing);
        }
        let (lx, ly, lw, lh) = bounds.initial_logical_rect();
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
            .position(lx, ly)
            .inner_size(lw, lh)
            .build()
        })
        .map_err(|e| e.to_string())?;

        configure_overlay_panel_window(&win, false);
        let _ = win.set_ignore_cursor_events(true);
        set_window_capture_excluded(&win, true);
        Ok(win)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_hidpi_bounds_place_border_and_pill_accurately() {
        let win_4k_200 = OverlayDisplayBounds {
            x: 3840,
            y: 0,
            width: 3840,
            height: 2160,
            scale_factor: 2.0,
            physical: true,
        };
        assert_eq!(
            win_4k_200.border_position(),
            Position::Physical(PhysicalPosition::new(3840, 0))
        );
        assert_eq!(
            win_4k_200.border_size(),
            Size::Physical(PhysicalSize::new(3840, 2160))
        );
        // Pill is 460 * 2 = 920px wide, centered on 3840px width -> offset (3840 - 920)/2 = 1460 -> x = 5300
        assert_eq!(
            win_4k_200.pill_position(),
            Position::Physical(PhysicalPosition::new(5300, 20))
        );
        assert_eq!(
            win_4k_200.pill_size(),
            Size::Physical(PhysicalSize::new(920, 116))
        );
    }

    #[test]
    fn logical_macos_bounds_preserve_logical_coordinates() {
        let mac_retina = OverlayDisplayBounds {
            x: 0,
            y: 0,
            width: 1512,
            height: 982,
            scale_factor: 2.0,
            physical: false,
        };
        assert_eq!(
            mac_retina.border_position(),
            Position::Logical(LogicalPosition::new(0.0, 0.0))
        );
        assert_eq!(
            mac_retina.border_size(),
            Size::Logical(LogicalSize::new(1512.0, 982.0))
        );
        assert_eq!(
            mac_retina.pill_position(),
            Position::Logical(LogicalPosition::new(526.0, 10.0))
        );
    }
}
