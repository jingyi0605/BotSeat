//! Zero-IO local screen control schema, geometry mapping, 128x72 pixel diff & 32x18 tile
//! change-gated filter, high-risk guard (`payment > delete > credentials > send`),
//! privacy mask config, and whitelisted safe log payload (`FP-090`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::CoreError;

pub const SCREEN_STREAM_PROTOCOL: &str = "botseat-screen-stream-v1";
pub const MAX_SCREEN_FRAME_BYTES: usize = 256_000;
pub const MAX_SCREEN_WIDTH: u32 = 1280;
pub const MIN_SCREEN_WIDTH: u32 = 320;
pub const JPEG_QUALITY_LADDER: [u8; 3] = [70, 55, 40];

pub const SAMPLE_WIDTH: usize = 128;
pub const SAMPLE_HEIGHT: usize = 72;
pub const SAMPLE_LEN: usize = SAMPLE_WIDTH * SAMPLE_HEIGHT; // 9,216
pub const TILE_COLS: usize = 32;
pub const TILE_ROWS: usize = 18;
pub const TOTAL_TILES: u16 = (TILE_COLS * TILE_ROWS) as u16; // 576
pub const LUMA_DIFF_THRESHOLD: u8 = 6;
pub const MIN_CHANGED_TILES: u16 = 3;
pub const CHANGE_DEBOUNCE_MS: u64 = 150;
pub const STREAM_MIN_INTERVAL_MS: u64 = 500; // <= 2 fps
pub const VOICE_STREAM_MIN_INTERVAL_MS: u64 = 1000; // <= 1 fps

pub const STABILITY_POLL_MS: u64 = 80;
pub const STABILITY_QUIET_MS: u64 = 240;
pub const STABILITY_TIMEOUT_MS: u64 = 2000;
pub const VOICE_STABILITY_POLL_MS: u64 = 60;
pub const VOICE_STABILITY_QUIET_MS: u64 = 120;
pub const VOICE_STABILITY_TIMEOUT_MS: u64 = 400;

pub const MAX_THEN_STEPS_NORMAL: usize = 9;
pub const MAX_THEN_STEPS_VOICE: usize = 31;
pub const MAX_STREAM_PUBLISHERS: usize = 16;
pub const MAX_STREAM_VIEWERS_PER_MACHINE: usize = 5;
pub const VIEWER_BACKPRESSURE_BYTES: usize = 1024 * 1024;
pub const USER_TAKEOVER_MOVE_THRESHOLD_PT: f64 = 24.0;
pub const SCREEN_IDLE_TIMEOUT_MS: u64 = 30_000;
pub const ESC_DOUBLE_PRESS_WINDOW_MS: u64 = 1_000;
pub const DEFAULT_CONFIRM_TIMEOUT_MS: u64 = 15_000;
pub const MIN_CONFIRM_TIMEOUT_MS: u64 = 3_000;
pub const MAX_CONFIRM_TIMEOUT_MS: u64 = 120_000;

/// Screen session FSM state (`design.md` §4.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScreenSessionState {
    #[default]
    Idle,
    Active,
    Stopped,
}

/// Supported `HostScreen` actions split cleanly into Drive vs Background accessibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HostScreenActionKind {
    // Drive & observation
    Screenshot,
    Click,
    Move,
    Drag,
    Type,
    Key,
    Scroll,
    Wait,
    // Background accessibility (never silently downgrades to Drive)
    AxPress,
    AxFocus,
    AxInsertText,
    FocusApp,
}

impl HostScreenActionKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Screenshot => "screenshot",
            Self::Click => "click",
            Self::Move => "move",
            Self::Drag => "drag",
            Self::Type => "type",
            Self::Key => "key",
            Self::Scroll => "scroll",
            Self::Wait => "wait",
            Self::AxPress => "ax_press",
            Self::AxFocus => "ax_focus",
            Self::AxInsertText => "ax_insert_text",
            Self::FocusApp => "focus_app",
        }
    }

    pub const fn is_drive_input(&self) -> bool {
        matches!(
            self,
            Self::Click | Self::Move | Self::Drag | Self::Type | Self::Key | Self::Scroll
        )
    }

    pub const fn requires_coordinate_frame(&self) -> bool {
        matches!(self, Self::Click | Self::Move | Self::Drag | Self::Scroll)
    }

    pub const fn is_background_ax(&self) -> bool {
        matches!(
            self,
            Self::AxPress | Self::AxFocus | Self::AxInsertText | Self::FocusApp
        )
    }

    pub const fn is_read_only_for_risk(&self) -> bool {
        matches!(
            self,
            Self::Screenshot
                | Self::Wait
                | Self::Move
                | Self::Scroll
                | Self::Drag
                | Self::AxFocus
                | Self::FocusApp
        )
    }
}

/// Background accessibility control selector.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostScreenAxTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idx: Option<usize>,
}

/// Single step in `HostScreenInput` (or inside `then`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostScreenStep {
    pub action: HostScreenActionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x2: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y2: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<Vec<(f64, f64)>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(default)]
    pub modifiers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<HostScreenAxTarget>,
    #[serde(default)]
    pub replace: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

impl HostScreenStep {
    pub fn validate(&self) -> Result<(), CoreError> {
        match self.action {
            HostScreenActionKind::Click
            | HostScreenActionKind::Move
            | HostScreenActionKind::Scroll => {
                if self.x.is_none() || self.y.is_none() {
                    return Err(CoreError::validation(
                        "invalid_screen_action",
                        format!(
                            "Action '{}' requires x and y coordinates",
                            self.action.as_str()
                        ),
                    ));
                }
            }
            HostScreenActionKind::Drag => {
                let has_endpoints =
                    self.x.is_some() && self.y.is_some() && self.x2.is_some() && self.y2.is_some();
                let has_path = self.path.as_ref().is_some_and(|p| p.len() >= 2);
                if !has_endpoints && !has_path {
                    return Err(CoreError::validation(
                        "invalid_screen_action",
                        "drag requires (x, y, x2, y2) or path with >= 2 points",
                    ));
                }
            }
            HostScreenActionKind::Type | HostScreenActionKind::AxInsertText => {
                if self.text.as_deref().is_none_or(str::is_empty) {
                    return Err(CoreError::validation(
                        "invalid_screen_action",
                        format!("Action '{}' requires non-empty text", self.action.as_str()),
                    ));
                }
                if self.action == HostScreenActionKind::AxInsertText {
                    self.validate_ax_locator()?;
                }
            }
            HostScreenActionKind::Key => {
                if self.key.as_deref().is_none_or(|k| k.trim().is_empty()) {
                    return Err(CoreError::validation(
                        "invalid_screen_action",
                        "key action requires non-empty key",
                    ));
                }
            }
            HostScreenActionKind::AxPress | HostScreenActionKind::AxFocus => {
                self.validate_ax_locator()?;
            }
            HostScreenActionKind::FocusApp => {
                let has_app = self.app.as_deref().is_some_and(|s| !s.trim().is_empty())
                    || self
                        .bundle_id
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                    || self.pid.is_some();
                if !has_app {
                    return Err(CoreError::validation(
                        "invalid_screen_action",
                        "focus_app requires at least one of app, bundleId, or pid",
                    ));
                }
            }
            HostScreenActionKind::Screenshot | HostScreenActionKind::Wait => {}
        }
        Ok(())
    }

    fn validate_ax_locator(&self) -> Result<(), CoreError> {
        let has_coords = self.x.is_some() && self.y.is_some();
        let has_partial_coords = self.x.is_some() ^ self.y.is_some();
        if has_partial_coords {
            return Err(CoreError::validation(
                "invalid_screen_action",
                "ax_* coordinates must provide both x and y",
            ));
        }
        let has_target = self.target.as_ref().is_some_and(|t| {
            t.role.is_some()
                || t.title.is_some()
                || t.identifier.is_some()
                || t.idx.is_some()
                || t.app.is_some()
                || t.bundle_id.is_some()
                || t.pid.is_some()
        });
        if !has_coords && !has_target {
            return Err(CoreError::validation(
                "invalid_screen_action",
                "ax_* actions require paired (x, y) coordinates or an accessibility target",
            ));
        }
        Ok(())
    }
}

/// Top-level `HostScreen` capability payload (`design.md` §3.2.4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostScreenInput {
    #[serde(flatten)]
    pub step: HostScreenStep,
    #[serde(default)]
    pub then: Vec<HostScreenStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_auth_epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_seq: Option<u64>,
    #[serde(default)]
    pub skip_stability_wait: bool,
}

impl HostScreenInput {
    pub fn validate(&self) -> Result<(), CoreError> {
        self.step.validate()?;
        let is_voice = self.voice_session_id.is_some();
        let max_then = if is_voice {
            MAX_THEN_STEPS_VOICE
        } else {
            MAX_THEN_STEPS_NORMAL
        };
        if self.then.len() > max_then {
            return Err(CoreError::validation(
                "invalid_screen_batch",
                format!(
                    "Batch 'then' has {} steps; maximum allowed is {max_then}",
                    self.then.len()
                ),
            ));
        }
        for step in &self.then {
            if step.action == HostScreenActionKind::Screenshot {
                return Err(CoreError::validation(
                    "invalid_screen_batch",
                    "Batch 'then' must not contain 'screenshot'",
                ));
            }
            step.validate()?;
        }
        Ok(())
    }

    pub fn all_steps(&self) -> Vec<&HostScreenStep> {
        let mut steps = Vec::with_capacity(1 + self.then.len());
        steps.push(&self.step);
        for s in &self.then {
            steps.push(s);
        }
        steps
    }
}

/// Global display bounding box (supports negative coordinates for secondary monitors).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DisplayInfo {
    pub id: String,
    pub name: String,
    pub primary: bool,
    pub bounds: ScreenBounds,
    pub scale_factor: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScreenFrameMeta {
    pub display: String,
    pub width: u32,
    pub height: u32,
    pub displays: Vec<DisplayInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostScreenResponse {
    pub kind: String,
    pub data: String,
    pub mime_type: String,
    pub frame: ScreenFrameMeta,
    pub actions: Vec<String>,
    pub machine_id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stability_note: Option<String>,
}

/// Select display by explicit ID or OS `primary == true` flag (never blindly index `0`).
pub fn select_target_display<'a>(
    displays: &'a [DisplayInfo],
    requested: Option<&str>,
) -> Result<&'a DisplayInfo, CoreError> {
    if displays.is_empty() {
        return Err(CoreError::unavailable(
            "display_unavailable",
            "No active displays detected on host machine",
        ));
    }
    if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return displays
            .iter()
            .find(|d| d.id == req || d.name == req)
            .ok_or_else(|| {
                CoreError::validation(
                    "display_not_found",
                    format!("Display '{req}' not found on host machine"),
                )
            });
    }
    if let Some(primary) = displays.iter().find(|d| d.primary) {
        return Ok(primary);
    }
    Ok(&displays[0])
}

/// Deterministic display topology fingerprint used to detect monitor changes (`display_changed`).
pub fn compute_display_topology_key(displays: &[DisplayInfo]) -> String {
    let mut parts: Vec<String> = displays
        .iter()
        .map(|d| {
            format!(
                "{}:{}:{:.2}:{:.2}:{:.2}:{:.2}:{:.3}",
                d.id,
                d.primary,
                d.bounds.x,
                d.bounds.y,
                d.bounds.width,
                d.bounds.height,
                d.scale_factor
            )
        })
        .collect();
    parts.sort();
    hex::encode(Sha256::digest(parts.join("|").as_bytes()))
}

/// Map image pixel coordinates `(frame_x, frame_y)` into global OS logical point coordinates,
/// accurately handling negative-offset monitors, portrait monitors, and HiDPI scaling.
pub fn map_frame_to_global(
    frame_x: f64,
    frame_y: f64,
    frame_width: u32,
    frame_height: u32,
    bounds: ScreenBounds,
) -> Result<(f64, f64), CoreError> {
    if frame_width == 0 || frame_height == 0 {
        return Err(CoreError::validation(
            "screenshot_required",
            "Frame dimensions must be non-zero",
        ));
    }
    let rx = (frame_x / f64::from(frame_width)).clamp(0.0, 1.0);
    let ry = (frame_y / f64::from(frame_height)).clamp(0.0, 1.0);
    let gx = bounds.x + rx * bounds.width;
    let gy = bounds.y + ry * bounds.height;
    Ok((gx, gy))
}

// ---------------------------------------------------------------------------
// 128x72 real-pixel luminance downsampling & 32x18 tile change-gated filter
// ---------------------------------------------------------------------------

/// Downsample a 4-bytes-per-pixel RGBA or BGRA buffer into a 128x72 luminance sample grid.
///
/// Uses mean of channels 0..=2 so it is invariant to RGBA vs BGRA byte order.
pub fn downsample_luma_grid(
    rgba_or_bgra: &[u8],
    width: u32,
    height: u32,
) -> Result<[u8; SAMPLE_LEN], CoreError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| {
            CoreError::validation("invalid_frame_buffer", "Frame dimensions overflow")
        })?;
    if width == 0 || height == 0 || rgba_or_bgra.len() < expected {
        return Err(CoreError::validation(
            "invalid_frame_buffer",
            "Raw pixel buffer smaller than width * height * 4",
        ));
    }

    let mut grid = [0u8; SAMPLE_LEN];
    let w = width as usize;
    let h = height as usize;
    for sy in 0..SAMPLE_HEIGHT {
        let src_y = ((sy * h) + (h / (2 * SAMPLE_HEIGHT))).min(h - 1);
        for sx in 0..SAMPLE_WIDTH {
            let src_x = ((sx * w) + (w / (2 * SAMPLE_WIDTH))).min(w - 1);
            let off = (src_y * w + src_x) * 4;
            let mean = (u16::from(rgba_or_bgra[off])
                + u16::from(rgba_or_bgra[off + 1])
                + u16::from(rgba_or_bgra[off + 2]))
                / 3;
            grid[sy * SAMPLE_WIDTH + sx] = mean as u8;
        }
    }
    Ok(grid)
}

/// Count how many of the 32x18 (576) tiles contain at least one sample point with
/// `|curr - prev| > threshold`.
pub fn count_changed_tiles(prev: &[u8; SAMPLE_LEN], curr: &[u8; SAMPLE_LEN], threshold: u8) -> u16 {
    const TILE_W: usize = SAMPLE_WIDTH / TILE_COLS; // 4
    const TILE_H: usize = SAMPLE_HEIGHT / TILE_ROWS; // 4
    let mut changed = 0u16;
    for ty in 0..TILE_ROWS {
        for tx in 0..TILE_COLS {
            let mut tile_dirty = false;
            'tile: for dy in 0..TILE_H {
                let row = (ty * TILE_H + dy) * SAMPLE_WIDTH;
                for dx in 0..TILE_W {
                    let idx = row + tx * TILE_W + dx;
                    if prev[idx].abs_diff(curr[idx]) > threshold {
                        tile_dirty = true;
                        break 'tile;
                    }
                }
            }
            if tile_dirty {
                changed += 1;
            }
        }
    }
    changed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeGateDecision {
    Emit { changed_tiles: u16 },
    DropUnchanged,
    DropBelowAreaThreshold { changed_tiles: u16 },
    DropDebouncing { changed_tiles: u16 },
    DropRateLimited { changed_tiles: u16 },
}

/// Pure deterministic change-gated frame filter (`design.md` §2.3.4).
#[derive(Debug, Clone)]
pub struct ChangeGatedFrameFilter {
    pub luma_threshold: u8,
    pub min_changed_tiles: u16,
    pub debounce_ms: u64,
    pub min_interval_ms: u64,
    last_sent: Option<[u8; SAMPLE_LEN]>,
    last_sent_at_ms: Option<u64>,
    change_started_at_ms: Option<u64>,
}

impl Default for ChangeGatedFrameFilter {
    fn default() -> Self {
        Self::new(false)
    }
}

impl ChangeGatedFrameFilter {
    pub fn new(voice_mode: bool) -> Self {
        Self {
            luma_threshold: LUMA_DIFF_THRESHOLD,
            min_changed_tiles: MIN_CHANGED_TILES,
            debounce_ms: CHANGE_DEBOUNCE_MS,
            min_interval_ms: if voice_mode {
                VOICE_STREAM_MIN_INTERVAL_MS
            } else {
                STREAM_MIN_INTERVAL_MS
            },
            last_sent: None,
            last_sent_at_ms: None,
            change_started_at_ms: None,
        }
    }

    pub fn set_voice_mode(&mut self, voice_mode: bool) {
        self.min_interval_ms = if voice_mode {
            VOICE_STREAM_MIN_INTERVAL_MS
        } else {
            STREAM_MIN_INTERVAL_MS
        };
    }

    pub fn reset(&mut self) {
        self.last_sent = None;
        self.last_sent_at_ms = None;
        self.change_started_at_ms = None;
    }

    /// Evaluate whether `curr` at monotonic timestamp `now_ms` should trigger lazy JPEG encoding.
    pub fn evaluate(&mut self, curr: &[u8; SAMPLE_LEN], now_ms: u64) -> ChangeGateDecision {
        let Some(prev) = &self.last_sent else {
            self.last_sent = Some(*curr);
            self.last_sent_at_ms = Some(now_ms);
            self.change_started_at_ms = None;
            return ChangeGateDecision::Emit {
                changed_tiles: TOTAL_TILES,
            };
        };

        let changed = count_changed_tiles(prev, curr, self.luma_threshold);
        if changed == 0 {
            self.change_started_at_ms = None;
            return ChangeGateDecision::DropUnchanged;
        }
        if changed < self.min_changed_tiles {
            self.change_started_at_ms = None;
            return ChangeGateDecision::DropBelowAreaThreshold {
                changed_tiles: changed,
            };
        }

        let started = *self.change_started_at_ms.get_or_insert(now_ms);
        if now_ms.saturating_sub(started) < self.debounce_ms {
            return ChangeGateDecision::DropDebouncing {
                changed_tiles: changed,
            };
        }

        if let Some(last_ts) = self.last_sent_at_ms
            && now_ms.saturating_sub(last_ts) < self.min_interval_ms
        {
            return ChangeGateDecision::DropRateLimited {
                changed_tiles: changed,
            };
        }

        self.last_sent = Some(*curr);
        self.last_sent_at_ms = Some(now_ms);
        self.change_started_at_ms = None;
        ChangeGateDecision::Emit {
            changed_tiles: changed,
        }
    }
}

// ---------------------------------------------------------------------------
// High-risk guard (`payment > delete > credentials > send`) & Privacy Mask
// ---------------------------------------------------------------------------

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum HighRiskCategory {
    Payment,
    Delete,
    Credentials,
    Send,
}

impl HighRiskCategory {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Payment => "payment",
            Self::Delete => "delete",
            Self::Credentials => "credentials",
            Self::Send => "send",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HighRiskCategoryToggles {
    pub send: bool,
    pub delete: bool,
    pub payment: bool,
    pub credentials: bool,
}

impl Default for HighRiskCategoryToggles {
    fn default() -> Self {
        Self {
            send: true,
            delete: true,
            payment: true,
            credentials: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HighRiskRuleConfig {
    pub enabled: bool,
    pub timeout_ms: u64,
    pub categories: HighRiskCategoryToggles,
    #[serde(default)]
    pub extra_keywords: Vec<String>,
    #[serde(default)]
    pub extra_trigger_roles: Vec<String>,
    #[serde(default)]
    pub ignored_keywords: Vec<String>,
}

impl Default for HighRiskRuleConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            timeout_ms: DEFAULT_CONFIRM_TIMEOUT_MS,
            categories: HighRiskCategoryToggles::default(),
            extra_keywords: Vec::new(),
            extra_trigger_roles: Vec::new(),
            ignored_keywords: Vec::new(),
        }
    }
}

impl HighRiskRuleConfig {
    pub fn clamped_timeout_ms(&self) -> u64 {
        self.timeout_ms
            .clamp(MIN_CONFIRM_TIMEOUT_MS, MAX_CONFIRM_TIMEOUT_MS)
    }

    pub fn is_category_enabled(&self, cat: HighRiskCategory) -> bool {
        match cat {
            HighRiskCategory::Payment => self.categories.payment,
            HighRiskCategory::Delete => self.categories.delete,
            HighRiskCategory::Credentials => self.categories.credentials,
            HighRiskCategory::Send => self.categories.send,
        }
    }
}

/// Sanitized accessibility inspection of a target UI element (NEVER contains field values).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TargetInspection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    #[serde(default)]
    pub secure: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HighRiskAssessment {
    pub category: HighRiskCategory,
    pub reason: String,
    pub target_summary: String,
}

const TRIGGER_ROLES: &[&str] = &[
    "axbutton",
    "axmenuitem",
    "axmenubutton",
    "axlink",
    "axconfirmbutton",
    "button",
    "menuitem",
    "hyperlink",
    "submit",
];

const TEXT_INPUT_ROLES: &[&str] = &[
    "axtextfield",
    "axtextarea",
    "axsecuretextfield",
    "axsearchfield",
    "axcombobox",
    "edit",
    "document",
    "textbox",
];

const SAFE_EXACT_TITLES: &[&str] = &[
    "cancel",
    "close",
    "back",
    "取消",
    "关闭",
    "返回",
    "sent",
    "drafts",
    "trash",
    "deleted items",
    "已发送",
    "草稿",
    "草稿箱",
    "回收站",
    "废纸篓",
];

const FALSE_POSITIVE_PATTERNS: &[&str] = &[
    "payment history",
    "payment methods",
    "order history",
    "sent items",
    "sent mail",
    "sent folder",
    "draft",
    "trash folder",
    "recently deleted",
    "支付记录",
    "交易记录",
    "账单明细",
    "已发送邮件",
    "草稿箱",
    "最近删除",
    "回收站",
];

const PAYMENT_KEYWORDS: &[&str] = &[
    "pay now",
    "place order",
    "complete purchase",
    "checkout",
    "confirm payment",
    "wire transfer",
    "submit order",
    "立即支付",
    "确认付款",
    "提交订单",
    "转账",
    "付款",
    "结账",
];

const DELETE_KEYWORDS: &[&str] = &[
    "delete",
    "remove permanently",
    "empty trash",
    "erase",
    "destroy",
    "drop table",
    "uninstall",
    "删除",
    "永久删除",
    "清空废纸篓",
    "销毁",
    "卸载",
];

const CREDENTIALS_KEYWORDS: &[&str] = &[
    "password",
    "passcode",
    "passphrase",
    "secret key",
    "api key",
    "private key",
    "totp",
    "one-time code",
    "2fa",
    "otp",
    "verification code",
    "密码",
    "口令",
    "私钥",
    "密钥",
    "验证码",
];

const SEND_KEYWORDS: &[&str] = &[
    "send",
    "send message",
    "send email",
    "publish",
    "post comment",
    "reply all",
    "发送",
    "发布",
    "提交评论",
    "群发",
];

const MESSAGING_APP_PATTERNS: &[&str] = &[
    "slack", "discord", "messages", "mail", "wechat", "feishu", "lark", "dingtalk", "telegram",
    "whatsapp", "teams", "微信", "飞书", "钉钉",
];

/// Evaluate whether a `HostScreenStep` triggers one of the 4 high-risk guards
/// (`payment > delete > credentials > send`).
pub fn assess_high_risk_action(
    step: &HostScreenStep,
    target: Option<&TargetInspection>,
    config: &HighRiskRuleConfig,
) -> Option<HighRiskAssessment> {
    if !config.enabled || step.action.is_read_only_for_risk() {
        return None;
    }

    let role_lower = target
        .and_then(|t| t.role.as_deref())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let subrole_lower = target
        .and_then(|t| t.subrole.as_deref())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let title_lower = target
        .and_then(|t| t.title.as_deref())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let combined_label = [
        target.and_then(|t| t.title.as_deref()).unwrap_or(""),
        target.and_then(|t| t.description.as_deref()).unwrap_or(""),
        target.and_then(|t| t.identifier.as_deref()).unwrap_or(""),
    ]
    .join(" ")
    .to_ascii_lowercase();
    let app_lower = [
        target.and_then(|t| t.app_name.as_deref()).unwrap_or(""),
        target.and_then(|t| t.bundle_id.as_deref()).unwrap_or(""),
    ]
    .join(" ")
    .to_ascii_lowercase();

    let is_secure_field = target.is_some_and(|t| {
        t.secure
            || role_lower == "axsecuretextfield"
            || subrole_lower == "axsecuretextfield"
            || matches_any(
                &combined_label,
                CREDENTIALS_KEYWORDS,
                &config.ignored_keywords,
            )
    });

    let summary = build_safe_target_summary(step.action, target);

    match step.action {
        HostScreenActionKind::Type | HostScreenActionKind::AxInsertText => {
            if is_secure_field && config.is_category_enabled(HighRiskCategory::Credentials) {
                return Some(HighRiskAssessment {
                    category: HighRiskCategory::Credentials,
                    reason: "Entering text into a password or credential field".to_owned(),
                    target_summary: summary,
                });
            }
            None
        }
        HostScreenActionKind::Click | HostScreenActionKind::AxPress => {
            if !is_trigger_role(&role_lower, &config.extra_trigger_roles) {
                return None;
            }
            if SAFE_EXACT_TITLES.contains(&title_lower.as_str())
                || FALSE_POSITIVE_PATTERNS
                    .iter()
                    .any(|p| combined_label.contains(p))
            {
                return None;
            }
            classify_label_by_priority(&combined_label, config).map(|cat| HighRiskAssessment {
                category: cat,
                reason: format!("Interactive control matched '{}' guard", cat.as_str()),
                target_summary: summary,
            })
        }
        HostScreenActionKind::Key => {
            let key_lower = step
                .key
                .as_deref()
                .map(|k| k.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let has_cmd_or_ctrl = step.modifiers.iter().any(|m| {
                matches!(
                    m.trim().to_ascii_lowercase().as_str(),
                    "cmd" | "command" | "meta" | "super" | "ctrl" | "control"
                )
            });

            // 1. Paste into password / credential field
            if has_cmd_or_ctrl
                && key_lower == "v"
                && is_secure_field
                && config.is_category_enabled(HighRiskCategory::Credentials)
            {
                return Some(HighRiskAssessment {
                    category: HighRiskCategory::Credentials,
                    reason: "Pasting into a password or credential field".to_owned(),
                    target_summary: summary,
                });
            }

            // 2. Cmd/Ctrl+Backspace/Delete outside a text input (Finder / file list deletion)
            if has_cmd_or_ctrl
                && matches!(key_lower.as_str(), "backspace" | "delete" | "forwarddelete")
                && !TEXT_INPUT_ROLES.contains(&role_lower.as_str())
                && config.is_category_enabled(HighRiskCategory::Delete)
            {
                return Some(HighRiskAssessment {
                    category: HighRiskCategory::Delete,
                    reason: "Delete shortcut outside text editor".to_owned(),
                    target_summary: summary,
                });
            }

            // 3. Cmd/Ctrl+Enter in messaging apps
            if has_cmd_or_ctrl
                && matches!(key_lower.as_str(), "enter" | "return")
                && MESSAGING_APP_PATTERNS.iter().any(|p| app_lower.contains(p))
                && config.is_category_enabled(HighRiskCategory::Send)
            {
                return Some(HighRiskAssessment {
                    category: HighRiskCategory::Send,
                    reason: "Send shortcut inside messaging application".to_owned(),
                    target_summary: summary,
                });
            }

            // 4. Return/Space activating a focused high-risk trigger button
            if matches!(key_lower.as_str(), "enter" | "return" | "space")
                && is_trigger_role(&role_lower, &config.extra_trigger_roles)
                && !SAFE_EXACT_TITLES.contains(&title_lower.as_str())
                && !FALSE_POSITIVE_PATTERNS
                    .iter()
                    .any(|p| combined_label.contains(p))
            {
                return classify_label_by_priority(&combined_label, config).map(|cat| {
                    HighRiskAssessment {
                        category: cat,
                        reason: format!(
                            "Activating focused '{}' control via keyboard",
                            cat.as_str()
                        ),
                        target_summary: summary,
                    }
                });
            }

            None
        }
        _ => None,
    }
}

fn is_trigger_role(role_lower: &str, extra_roles: &[String]) -> bool {
    if role_lower.is_empty() {
        return false;
    }
    TRIGGER_ROLES.contains(&role_lower)
        || extra_roles
            .iter()
            .any(|r| r.trim().eq_ignore_ascii_case(role_lower))
}

fn classify_label_by_priority(
    combined_lower: &str,
    config: &HighRiskRuleConfig,
) -> Option<HighRiskCategory> {
    if config.is_category_enabled(HighRiskCategory::Payment)
        && matches_any(combined_lower, PAYMENT_KEYWORDS, &config.ignored_keywords)
    {
        return Some(HighRiskCategory::Payment);
    }
    if config.is_category_enabled(HighRiskCategory::Delete)
        && matches_any(combined_lower, DELETE_KEYWORDS, &config.ignored_keywords)
    {
        return Some(HighRiskCategory::Delete);
    }
    if config.is_category_enabled(HighRiskCategory::Credentials)
        && matches_any(
            combined_lower,
            CREDENTIALS_KEYWORDS,
            &config.ignored_keywords,
        )
    {
        return Some(HighRiskCategory::Credentials);
    }
    if config.is_category_enabled(HighRiskCategory::Send)
        && (matches_any(combined_lower, SEND_KEYWORDS, &config.ignored_keywords)
            || config.extra_keywords.iter().any(|kw| {
                let k = kw.trim().to_ascii_lowercase();
                !k.is_empty()
                    && combined_lower.contains(&k)
                    && !is_ignored(&k, &config.ignored_keywords)
            }))
    {
        return Some(HighRiskCategory::Send);
    }
    None
}

fn matches_any(haystack: &str, keywords: &[&str], ignored: &[String]) -> bool {
    keywords
        .iter()
        .any(|kw| !is_ignored(kw, ignored) && haystack.contains(kw))
}

fn is_ignored(kw: &str, ignored: &[String]) -> bool {
    ignored.iter().any(|ig| ig.trim().eq_ignore_ascii_case(kw))
}

fn build_safe_target_summary(
    action: HostScreenActionKind,
    target: Option<&TargetInspection>,
) -> String {
    let app = target
        .and_then(|t| t.app_name.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or("active application");
    let role = target
        .and_then(|t| t.role.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or("control");
    format!("{} on {} ({})", action.as_str(), app, role)
}

/// Privacy mask rules for blacking out password managers and sensitive windows before JPEG encoding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyMaskConfig {
    pub enabled: bool,
    pub padding_px: u32,
    pub masked_bundle_ids: Vec<String>,
    pub masked_process_names: Vec<String>,
    pub masked_window_title_patterns: Vec<String>,
}

impl Default for PrivacyMaskConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            padding_px: 4,
            masked_bundle_ids: vec![
                "com.1password.1password".to_owned(),
                "com.bitwarden.desktop".to_owned(),
                "com.apple.keychainaccess".to_owned(),
                "com.apple.Passwords".to_owned(),
            ],
            masked_process_names: vec![
                "1password".to_owned(),
                "bitwarden".to_owned(),
                "keepassxc".to_owned(),
                "keychain access".to_owned(),
            ],
            masked_window_title_patterns: vec![
                "passwords".to_owned(),
                "keychain".to_owned(),
                "incognito".to_owned(),
                "private browsing".to_owned(),
            ],
        }
    }
}

impl PrivacyMaskConfig {
    pub fn should_mask(
        &self,
        bundle_id: Option<&str>,
        process_name: Option<&str>,
        window_title: Option<&str>,
    ) -> bool {
        if !self.enabled {
            return false;
        }
        if let Some(bid) = bundle_id
            && self
                .masked_bundle_ids
                .iter()
                .any(|m| m.eq_ignore_ascii_case(bid))
        {
            return true;
        }
        if let Some(proc_name) = process_name {
            let p = proc_name.to_ascii_lowercase();
            if self
                .masked_process_names
                .iter()
                .any(|m| p.contains(&m.to_ascii_lowercase()))
            {
                return true;
            }
        }
        if let Some(title) = window_title {
            let t = title.to_ascii_lowercase();
            if self
                .masked_window_title_patterns
                .iter()
                .any(|m| t.contains(&m.to_ascii_lowercase()))
            {
                return true;
            }
        }
        false
    }
}

/// Strictly whitelisted metadata-only structured log record for `HostScreen` calls.
///
/// Structural invariant: contains ZERO screenshot bytes, typed characters, or UI control titles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HostScreenSafeLog {
    pub machine_id: String,
    pub bot_id: String,
    pub call_id: String,
    pub actions: Vec<String>,
    pub duration_ms: u64,
    pub result: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
}

/// WebSocket message envelope for `botseat-screen-stream-v1` (`docs/host-bridge-and-screen-protocol.md` §4.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScreenStreamMessage {
    #[serde(rename_all = "camelCase")]
    Frame {
        seq: u64,
        captured_at: String,
        display: String,
        width: u32,
        height: u32,
        displays: Vec<DisplayInfo>,
        mime_type: String,
        data: String,
        byte_length: usize,
        changed_tiles: u16,
        total_tiles: u16,
    },
    #[serde(rename_all = "camelCase")]
    SessionEnd {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    VoiceConfirmation {
        voice_session_id: String,
        call_id: String,
        category: HighRiskCategory,
        status: String,
    },
}

impl ScreenStreamMessage {
    pub fn validate(&self) -> Result<(), CoreError> {
        if let Self::Frame {
            width,
            height,
            mime_type,
            byte_length,
            total_tiles,
            ..
        } = self
        {
            if *width == 0 || *width > 8192 || *height == 0 || *height > 8192 {
                return Err(CoreError::validation(
                    "invalid_screen_frame",
                    "Frame dimensions must be in 1..=8192",
                ));
            }
            if mime_type != "image/jpeg" {
                return Err(CoreError::validation(
                    "invalid_screen_frame",
                    "Screen frame mimeType must be image/jpeg",
                ));
            }
            if *byte_length > MAX_SCREEN_FRAME_BYTES {
                return Err(CoreError::validation(
                    "screen_frame_too_large",
                    format!("Frame exceeds {MAX_SCREEN_FRAME_BYTES} byte ceiling"),
                ));
            }
            if *total_tiles != TOTAL_TILES {
                return Err(CoreError::validation(
                    "invalid_screen_frame",
                    format!("totalTiles must be {TOTAL_TILES}"),
                ));
            }
        }
        Ok(())
    }
}

/// Sanitized accessibility item returned by `/v1/screen/ax-list`.
/// Password / secure fields (`secure == true`) MUST strip `title` and `identifier`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AxListItem {
    pub idx: usize,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    pub secure: bool,
    pub bounds: ScreenBounds,
}

impl AxListItem {
    pub fn sanitized(mut self) -> Self {
        if self.secure {
            self.title = None;
            self.identifier = None;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_diff_change_gate_filters_noise_debounces_and_rate_limits() {
        let mut filter = ChangeGatedFrameFilter::new(false);
        let base = [100u8; SAMPLE_LEN];

        // First frame always emits
        assert!(matches!(
            filter.evaluate(&base, 0),
            ChangeGateDecision::Emit { changed_tiles: 576 }
        ));

        // Identical frame dropped
        assert_eq!(
            filter.evaluate(&base, 100),
            ChangeGateDecision::DropUnchanged
        );

        // 2-tile jitter (e.g. clock / cursor) dropped (< 3 tiles)
        let mut two_tiles = base;
        two_tiles[0] = 150;
        two_tiles[4] = 150;
        assert_eq!(
            filter.evaluate(&two_tiles, 200),
            ChangeGateDecision::DropBelowAreaThreshold { changed_tiles: 2 }
        );

        // 3-tile real change -> debounced for 150ms, then rate-limited until 500ms, then emits!
        let mut three_tiles = two_tiles;
        three_tiles[8] = 150;
        assert_eq!(
            filter.evaluate(&three_tiles, 250),
            ChangeGateDecision::DropDebouncing { changed_tiles: 3 }
        );
        // After 150ms debounce (t=400), still within 500ms 2fps rate limit from t=0
        assert_eq!(
            filter.evaluate(&three_tiles, 400),
            ChangeGateDecision::DropRateLimited { changed_tiles: 3 }
        );
        // At t=500 -> emits!
        assert_eq!(
            filter.evaluate(&three_tiles, 500),
            ChangeGateDecision::Emit { changed_tiles: 3 }
        );
    }

    #[test]
    fn risk_guard_priority_and_false_positive_matrix() {
        let cfg = HighRiskRuleConfig::default();

        // Priority: Payment > Delete
        let click_step = HostScreenStep {
            action: HostScreenActionKind::Click,
            x: Some(10.0),
            y: Some(10.0),
            x2: None,
            y2: None,
            path: None,
            button: None,
            count: None,
            modifiers: vec![],
            hold_duration_ms: None,
            text: None,
            key: None,
            direction: None,
            amount: None,
            duration_ms: None,
            target: None,
            replace: false,
            app: None,
            bundle_id: None,
            pid: None,
        };
        let pay_and_del = TargetInspection {
            role: Some("AXButton".into()),
            title: Some("Delete & Pay Now".into()),
            ..Default::default()
        };
        assert_eq!(
            assess_high_risk_action(&click_step, Some(&pay_and_del), &cfg)
                .unwrap()
                .category,
            HighRiskCategory::Payment
        );

        // False-positive navigation items MUST NOT trigger
        for safe in ["已发送", "草稿箱", "回收站", "Payment History", "Cancel"] {
            let t = TargetInspection {
                role: Some("AXButton".into()),
                title: Some(safe.into()),
                ..Default::default()
            };
            assert!(
                assess_high_risk_action(&click_step, Some(&t), &cfg).is_none(),
                "Safe title '{safe}' should not trigger high-risk guard"
            );
        }

        // Typing "delete" into normal editor MUST NOT trigger; typing into password field MUST trigger credentials
        let type_step = HostScreenStep {
            action: HostScreenActionKind::Type,
            text: Some("Please send or delete this draft".into()),
            ..click_step.clone()
        };
        let normal_editor = TargetInspection {
            role: Some("AXTextArea".into()),
            title: Some("Notes".into()),
            secure: false,
            ..Default::default()
        };
        assert!(assess_high_risk_action(&type_step, Some(&normal_editor), &cfg).is_none());

        let pwd_field = TargetInspection {
            role: Some("AXSecureTextField".into()),
            secure: true,
            ..Default::default()
        };
        assert_eq!(
            assess_high_risk_action(&type_step, Some(&pwd_field), &cfg)
                .unwrap()
                .category,
            HighRiskCategory::Credentials
        );

        // Cmd+Enter in Slack triggers Send
        let key_send = HostScreenStep {
            action: HostScreenActionKind::Key,
            key: Some("Enter".into()),
            modifiers: vec!["cmd".into()],
            ..click_step
        };
        let slack = TargetInspection {
            app_name: Some("Slack".into()),
            role: Some("AXTextArea".into()),
            ..Default::default()
        };
        assert_eq!(
            assess_high_risk_action(&key_send, Some(&slack), &cfg)
                .unwrap()
                .category,
            HighRiskCategory::Send
        );
    }

    #[test]
    fn display_selection_prefers_primary_and_maps_negative_offset_coordinates() {
        let displays = vec![
            DisplayInfo {
                id: "left-vertical".into(),
                name: "Left Portrait".into(),
                primary: false,
                bounds: ScreenBounds {
                    x: -1080.0,
                    y: -200.0,
                    width: 1080.0,
                    height: 1920.0,
                },
                scale_factor: 2.0,
            },
            DisplayInfo {
                id: "main".into(),
                name: "Built-in Retina".into(),
                primary: true,
                bounds: ScreenBounds {
                    x: 0.0,
                    y: 0.0,
                    width: 1512.0,
                    height: 982.0,
                },
                scale_factor: 2.0,
            },
        ];
        assert_eq!(select_target_display(&displays, None).unwrap().id, "main");
        let left = select_target_display(&displays, Some("left-vertical")).unwrap();
        let (gx, gy) = map_frame_to_global(540.0, 960.0, 1080, 1920, left.bounds).unwrap();
        assert!((gx - (-540.0)).abs() < 1e-6);
        assert!((gy - 760.0).abs() < 1e-6);
    }

    #[test]
    fn batch_validation_enforces_step_caps_and_forbids_then_screenshot() {
        let mut inp = HostScreenInput {
            step: HostScreenStep {
                action: HostScreenActionKind::Wait,
                x: None,
                y: None,
                x2: None,
                y2: None,
                path: None,
                button: None,
                count: None,
                modifiers: vec![],
                hold_duration_ms: None,
                text: None,
                key: None,
                direction: None,
                amount: None,
                duration_ms: Some(10),
                target: None,
                replace: false,
                app: None,
                bundle_id: None,
                pid: None,
            },
            then: vec![],
            machine_id: None,
            display: None,
            voice_session_id: None,
            voice_auth_epoch: None,
            frame_seq: None,
            skip_stability_wait: false,
        };
        assert!(inp.validate().is_ok());

        inp.then = vec![inp.step.clone(); 10];
        assert!(inp.validate().is_err());
        inp.voice_session_id = Some("vs-1".into());
        assert!(inp.validate().is_ok());
        inp.then = vec![inp.step.clone(); 32];
        assert!(inp.validate().is_err());

        inp.then = vec![HostScreenStep {
            action: HostScreenActionKind::Screenshot,
            ..inp.step.clone()
        }];
        assert!(inp.validate().is_err());
    }
}
