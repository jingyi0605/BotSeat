use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{DesktopError, DesktopResult};
use crate::screenbot::capture::DisplayRect;

pub const MAX_BOTDOCK_ACTIVE_BOTS: usize = 50;
pub const MAX_BOTDOCK_ROSTER_BOTS: usize = 100;
pub const CAPSULE_EDGE_MARGIN: i32 = 16;
/// Vertical overlap between the capsule window and the composer window (both carry transparent
/// padding for their shadows, mirroring OutcomeGo's `shadowOverlap = 21`).
pub const COMPOSER_SHADOW_OVERLAP: i32 = 21;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotDockSurface {
    Off,
    Snoozed,
    Compact,
    Invitation,
    Composer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockSide {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComposerAnchor {
    Above,
    Below,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SnoozePreset {
    #[serde(rename = "5m")]
    FiveMinutes,
    #[serde(rename = "30m")]
    ThirtyMinutes,
    #[serde(rename = "1h")]
    OneHour,
    #[serde(rename = "today")]
    Today,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockBot {
    pub id: String,
    pub name: String,
    pub messages: u32,
    pub goals: u32,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub channel_id: Option<String>,
    /// Persisted robot look (`robot-v1-*`) or symbol, drawn exactly like the main window does.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    /// Small data URL of an uploaded avatar, resolved by the main window (the dock has no session).
    #[serde(default)]
    pub avatar_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockRosterBot {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub is_primary: bool,
    #[serde(default)]
    pub channel_id: Option<String>,
    /// Persisted robot look (`robot-v1-*`) or symbol, drawn exactly like the main window does.
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    /// Small data URL of an uploaded avatar, resolved by the main window (the dock has no session).
    #[serde(default)]
    pub avatar_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockOutcomeCounts {
    pub action: u32,
    pub review: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockState {
    pub account_scope: String,
    pub locale: String,
    pub appearance: String,
    pub bots: Vec<BotDockBot>,
    pub roster: Vec<BotDockRosterBot>,
    #[serde(default)]
    pub outcomes: Option<BotDockOutcomeCounts>,
    #[serde(default)]
    pub any_running: bool,
}

impl BotDockState {
    /// Normalizes state bounds: only bots with `messages + goals > 0` up to 50 items,
    /// roster capped at 100 items, and `outcomes` stripped when `action + review == 0`.
    pub fn normalized(mut self) -> Self {
        self.bots.retain(|b| b.messages + b.goals > 0);
        self.bots.truncate(MAX_BOTDOCK_ACTIVE_BOTS);
        self.roster.truncate(MAX_BOTDOCK_ROSTER_BOTS);
        if let Some(ref oc) = self.outcomes {
            if oc.action + oc.review == 0 {
                self.outcomes = None;
            }
        }
        self
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SavedDockPosition {
    pub x: i32,
    pub y: i32,
    pub width: i32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockSettings {
    pub enabled: bool,
    #[serde(default)]
    pub position: Option<SavedDockPosition>,
    #[serde(default)]
    pub hidden_until: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DockComposerAnchor {
    pub right: bool,
    pub bottom: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputedDockBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub side: DockSide,
    pub composer_anchor: ComposerAnchor,
}

impl ComputedDockBounds {
    pub fn composer_anchor_flags(&self) -> DockComposerAnchor {
        DockComposerAnchor {
            right: self.side == DockSide::Right,
            bottom: self.composer_anchor == ComposerAnchor::Above,
        }
    }
}

pub fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Computes snooze expiry Unix ms for `5m`, `30m`, `1h`, or `today` (local next midnight).
pub fn compute_snooze_until(preset: SnoozePreset, now_ms: i64) -> i64 {
    match preset {
        SnoozePreset::FiveMinutes => now_ms + 5 * 60 * 1_000,
        SnoozePreset::ThirtyMinutes => now_ms + 30 * 60 * 1_000,
        SnoozePreset::OneHour => now_ms + 60 * 60 * 1_000,
        SnoozePreset::Today => compute_local_next_midnight_ms(now_ms),
    }
}

fn compute_local_next_midnight_ms(now_ms: i64) -> i64 {
    #[cfg(unix)]
    {
        let secs = (now_ms / 1_000) as libc::time_t;
        unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            if !libc::localtime_r(&secs, &mut tm).is_null() {
                tm.tm_hour = 0;
                tm.tm_min = 0;
                tm.tm_sec = 0;
                tm.tm_mday += 1;
                tm.tm_isdst = -1;
                let next_mid = libc::mktime(&mut tm);
                if next_mid > secs {
                    return (next_mid as i64) * 1_000;
                }
            }
        }
    }
    // Portable fallback: next UTC midnight
    let day_ms = 86_400_000i64;
    ((now_ms / day_ms) + 1) * day_ms
}

/// Computes anchored & clamped `BotDock` coordinates across multiple displays:
/// - If `saved` is present on any active monitor, preserves its left/right anchor and expands
///   inward when width changes so the capsule never clips off-screen.
/// - If a secondary display was unplugged (saved center outside all active monitors), automatically
///   falls back to the primary display's bottom-right `work_area`.
pub fn compute_anchored_bounds(
    saved: Option<SavedDockPosition>,
    new_width: i32,
    new_height: i32,
    displays: &[DisplayRect],
    primary: DisplayRect,
) -> ComputedDockBounds {
    let clamped_w = new_width.max(44).min(primary.width.max(44));
    let clamped_h = new_height.max(44).min(primary.height.max(44));

    if let Some(pos) = saved {
        let center_x = pos.x + pos.width / 2;
        let center_y = pos.y + clamped_h / 2;
        if let Some(target_area) = displays.iter().copied().find(|area| {
            center_x >= area.x
                && center_x <= area.x + area.width
                && center_y >= area.y
                && center_y <= area.y + area.height
        }) {
            let area_mid_x = target_area.x + target_area.width / 2;
            let side = if center_x > area_mid_x {
                DockSide::Right
            } else {
                DockSide::Left
            };

            // Expand inward from the anchored side
            let raw_x = match side {
                DockSide::Right => (pos.x + pos.width) - clamped_w,
                DockSide::Left => pos.x,
            };
            let max_x = target_area.x + target_area.width - clamped_w - CAPSULE_EDGE_MARGIN;
            let min_x = target_area.x + CAPSULE_EDGE_MARGIN;
            let x = if min_x <= max_x {
                raw_x.clamp(min_x, max_x)
            } else {
                target_area.x
            };

            let max_y = target_area.y + target_area.height - clamped_h - CAPSULE_EDGE_MARGIN;
            let min_y = target_area.y + CAPSULE_EDGE_MARGIN;
            let y = if min_y <= max_y {
                pos.y.clamp(min_y, max_y)
            } else {
                target_area.y
            };

            let composer_anchor = if (y + clamped_h / 2) > (target_area.y + target_area.height / 2)
            {
                ComposerAnchor::Above
            } else {
                ComposerAnchor::Below
            };

            return ComputedDockBounds {
                x,
                y,
                width: clamped_w,
                height: clamped_h,
                side,
                composer_anchor,
            };
        }
    }

    // Default bottom-right of primary work_area
    let x = (primary.x + primary.width - clamped_w - CAPSULE_EDGE_MARGIN).max(primary.x);
    let y = (primary.y + primary.height - clamped_h - CAPSULE_EDGE_MARGIN).max(primary.y);
    ComputedDockBounds {
        x,
        y,
        width: clamped_w,
        height: clamped_h,
        side: DockSide::Right,
        composer_anchor: ComposerAnchor::Above,
    }
}

/// Resolves which horizontal half of its display a capsule rect currently occupies.
pub fn resolve_dock_side_for_rect(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    displays: &[DisplayRect],
    primary: DisplayRect,
) -> DockSide {
    let center_x = x + width / 2;
    let center_y = y + height / 2;
    let area = displays
        .iter()
        .copied()
        .find(|area| {
            center_x >= area.x
                && center_x <= area.x + area.width
                && center_y >= area.y
                && center_y <= area.y + area.height
        })
        .unwrap_or(primary);
    if center_x > area.x + area.width / 2 {
        DockSide::Right
    } else {
        DockSide::Left
    }
}

/// Places the composer window directly against the capsule on the same display, mirroring
/// OutcomeGo's `placeDockComposer`: right-aligned when the capsule is on the right half,
/// left-aligned when on the left half, above when in the lower half, and below when in the upper
/// half, clamped cleanly inside the display work area.
pub fn place_dock_composer(
    capsule: &ComputedDockBounds,
    width: i32,
    height: i32,
    displays: &[DisplayRect],
    primary: DisplayRect,
) -> ComputedDockBounds {
    let center_x = capsule.x + capsule.width / 2;
    let center_y = capsule.y + capsule.height / 2;
    let area = displays
        .iter()
        .copied()
        .find(|area| {
            center_x >= area.x
                && center_x <= area.x + area.width
                && center_y >= area.y
                && center_y <= area.y + area.height
        })
        .unwrap_or(primary);

    let clamped_w = width.max(44).min(area.width.max(44));
    let clamped_h = height.max(44).min(area.height.max(44));
    let anchor = capsule.composer_anchor_flags();

    let raw_x = if anchor.right {
        capsule.x + capsule.width - clamped_w
    } else {
        capsule.x
    };
    let raw_y = if anchor.bottom {
        capsule.y - clamped_h + COMPOSER_SHADOW_OVERLAP
    } else {
        capsule.y + capsule.height - COMPOSER_SHADOW_OVERLAP
    };

    let max_x = area.x + (area.width - clamped_w).max(0);
    let max_y = area.y + (area.height - clamped_h).max(0);
    let x = raw_x.clamp(area.x, max_x);
    let y = raw_y.clamp(area.y, max_y);

    ComputedDockBounds {
        x,
        y,
        width: clamped_w,
        height: clamped_h,
        side: capsule.side,
        composer_anchor: capsule.composer_anchor,
    }
}

pub fn load_botdock_settings(path: &PathBuf) -> BotDockSettings {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<BotDockSettings>(&raw).ok())
        .unwrap_or_default()
}

pub fn save_botdock_settings(path: &PathBuf, settings: &BotDockSettings) -> DesktopResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| DesktopError::storage(format!("Failed to create BotDock dir: {e}")))?;
    }
    let tmp = path.with_extension("json.next");
    let data = serde_json::to_vec_pretty(settings)
        .map_err(|e| DesktopError::storage(format!("Failed to serialize BotDock settings: {e}")))?;
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .map_err(|e| DesktopError::storage(format!("Failed to open BotDock tmp: {e}")))?;
        f.write_all(&data)
            .map_err(|e| DesktopError::storage(format!("Failed to write BotDock tmp: {e}")))?;
        f.sync_all()
            .map_err(|e| DesktopError::storage(format!("Failed to fsync BotDock tmp: {e}")))?;
    }
    fs::rename(&tmp, path)
        .map_err(|e| DesktopError::storage(format!("Failed to commit BotDock settings: {e}")))?;
    Ok(())
}
