pub mod global_drag;
pub mod macos_drag;
pub mod model;
pub mod windows_drag;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::ipc::{InvokeBody, Request};
use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Position, Size, State, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, WindowEvent,
};
use uuid::Uuid;

use crate::durable_send::DurableSendStore;
use crate::error::{DesktopError, DesktopResult};
use crate::overlay_panel::build_overlay_panel_window;
use crate::prefs::PrefsStore;
use crate::screenbot::capture::DisplayRect;
use crate::window::{
    BOTDOCK_CAPSULE_LABEL, BOTDOCK_COMPOSER_LABEL, BOTDOCK_INVITATION_LABEL, MAIN_WINDOW_LABEL,
    ensure_main_window, ensure_window_in, focus_main_window, query_monitor_work_areas,
    show_and_focus_overlay_panel, show_overlay_panel_inactive,
};

use self::global_drag::{
    DRAG_POLL_INTERVAL_MS, DRAG_POLL_TIMEOUT_SECS, DroppedFileSummary, MAX_BOTDOCK_DROP_FILES,
    MAX_BOTDOCK_DROP_TOTAL_BYTES, ingest_dropped_paths, resolve_safe_mime, validate_safe_file_name,
};
use self::model::{
    BotDockSettings, BotDockState, BotDockSurface, ComputedDockBounds, DockComposerAnchor,
    DockSide, SavedDockPosition, SnoozePreset, compute_anchored_bounds, compute_snooze_until,
    load_botdock_settings, now_unix_ms, place_dock_composer, resolve_dock_side_for_rect,
    save_botdock_settings,
};

pub const DEFAULT_CAPSULE_WIDTH: i32 = 96;
pub const DEFAULT_CAPSULE_HEIGHT: i32 = 96;
pub const INVITATION_WIDTH: i32 = 304;
pub const INVITATION_HEIGHT: i32 = 96;
pub const COMPOSER_WIDTH: i32 = 364;
pub const COMPOSER_HEIGHT: i32 = 164;

pub const MENU_ID_OPEN_APP: &str = "botdock.open_app";
pub const MENU_ID_SNOOZE_5M: &str = "botdock.snooze.5m";
pub const MENU_ID_SNOOZE_30M: &str = "botdock.snooze.30m";
pub const MENU_ID_SNOOZE_1H: &str = "botdock.snooze.1h";
pub const MENU_ID_SNOOZE_TODAY: &str = "botdock.snooze.today";
pub const MENU_ID_DISABLE: &str = "botdock.disable";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BotDockSendMode {
    Chat,
    Outcome,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockSendRequest {
    pub bot_id: String,
    pub mode: BotDockSendMode,
    pub content: String,
    #[serde(default)]
    pub dropped_ids: Vec<String>,
    /// True when the sender named the Bot (an `@mention` or an explicit pick) rather than
    /// relying on the default one.
    #[serde(default)]
    pub bot_specified: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockStagedAttachmentMeta {
    pub staging_id: String,
    pub file_name: String,
    pub mime_type: String,
    pub byte_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockDeliverEvent {
    pub delivery_id: String,
    pub nonce: String,
    pub account_epoch: u64,
    pub bot_id: String,
    pub mode: BotDockSendMode,
    pub content: String,
    #[serde(default)]
    pub bot_specified: bool,
    pub staged_attachments: Vec<BotDockStagedAttachmentMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockDeliveryReply {
    pub delivery_id: String,
    pub account_epoch: u64,
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockDroppedFilePublic {
    pub id: String,
    pub file_name: String,
    pub mime_type: String,
    pub byte_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockSnapshotView {
    pub surface: BotDockSurface,
    pub settings: BotDockSettings,
    pub state: Option<BotDockState>,
    pub account_epoch: u64,
    pub dropped_files: Vec<BotDockDroppedFilePublic>,
    pub side: DockSide,
    pub composer_anchor: Option<DockComposerAnchor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotDockContextAction {
    pub action: String,
    #[serde(default)]
    pub snooze: Option<SnoozePreset>,
}

#[derive(Debug)]
pub struct PublishStateOutcome {
    pub scope_changed: bool,
    pub prev_surface: BotDockSurface,
    pub surface: BotDockSurface,
    pub orphan_staged: Vec<(String, String)>,
}

struct BotDockInner {
    account_epoch: u64,
    state: Option<BotDockState>,
    settings: BotDockSettings,
    surface: BotDockSurface,
    capsule_width: i32,
    capsule_height: i32,
    composer_width: Option<i32>,
    composer_height: Option<i32>,
    side: DockSide,
    composer_anchor: Option<DockComposerAnchor>,
    dropped_files: Vec<DroppedFileSummary>,
    pending_deliveries: HashMap<String, (String, Vec<String>)>,
    drag_active: Option<Arc<AtomicBool>>,
}

pub struct BotDockController {
    settings_path: PathBuf,
    inner: Mutex<BotDockInner>,
    /// When the composer last closed because it lost focus. A click on the capsule that caused
    /// that focus loss must close the composer, not reopen it.
    composer_blur_closed_at: Mutex<Option<Instant>>,
    composer_opened_at: Mutex<Option<Instant>>,
}

/// Focus losses this soon after the composer opened are ignored (brief activation churn).
const COMPOSER_OPEN_GRACE: Duration = Duration::from_millis(200);

/// A capsule click this soon after the composer closed itself on blur is the click that closed it.
const COMPOSER_BLUR_TOGGLE_WINDOW: Duration = Duration::from_millis(600);

impl BotDockController {
    pub fn from_app(app: &AppHandle) -> Self {
        let base = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("botseat-desktop"));
        Self::new(base.join("botdock-settings.json"))
    }

    pub fn new(settings_path: PathBuf) -> Self {
        let settings = load_botdock_settings(&settings_path);
        let initial_surface = resolve_resting_surface(&settings, false, now_unix_ms());
        Self {
            settings_path,
            composer_blur_closed_at: Mutex::new(None),
            composer_opened_at: Mutex::new(None),
            inner: Mutex::new(BotDockInner {
                account_epoch: 1,
                state: None,
                settings,
                surface: initial_surface,
                capsule_width: DEFAULT_CAPSULE_WIDTH,
                capsule_height: DEFAULT_CAPSULE_HEIGHT,
                composer_width: None,
                composer_height: None,
                side: DockSide::Right,
                composer_anchor: None,
                dropped_files: Vec::new(),
                pending_deliveries: HashMap::new(),
                drag_active: None,
            }),
        }
    }

    pub fn snapshot(&self) -> DesktopResult<BotDockSnapshotView> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        Ok(BotDockSnapshotView {
            surface: guard.surface,
            settings: guard.settings.clone(),
            state: guard.state.clone(),
            account_epoch: guard.account_epoch,
            dropped_files: guard
                .dropped_files
                .iter()
                .map(|f| BotDockDroppedFilePublic {
                    id: f.id.clone(),
                    file_name: f.file_name.clone(),
                    mime_type: f.mime_type.clone(),
                    byte_size: f.byte_size,
                })
                .collect(),
            side: guard.side,
            composer_anchor: guard.composer_anchor,
        })
    }

    pub fn capsule_dimensions(&self) -> (i32, i32, Option<SavedDockPosition>) {
        self.inner
            .lock()
            .map(|g| (g.capsule_width, g.capsule_height, g.settings.position))
            .unwrap_or((DEFAULT_CAPSULE_WIDTH, DEFAULT_CAPSULE_HEIGHT, None))
    }

    pub fn set_capsule_dimensions(&self, width: i32, height: i32) {
        if let Ok(mut g) = self.inner.lock() {
            g.capsule_width = width.max(44);
            g.capsule_height = height.max(44);
        }
    }

    pub fn composer_dimensions(&self) -> (i32, i32) {
        self.inner
            .lock()
            .map(|g| {
                (
                    g.composer_width.unwrap_or(COMPOSER_WIDTH),
                    g.composer_height.unwrap_or(COMPOSER_HEIGHT),
                )
            })
            .unwrap_or((COMPOSER_WIDTH, COMPOSER_HEIGHT))
    }

    pub fn set_composer_dimensions(&self, width: i32, height: i32) {
        if let Ok(mut g) = self.inner.lock() {
            g.composer_width = Some(width.max(44));
            g.composer_height = Some(height.max(44));
        }
    }

    pub fn has_roster(&self) -> bool {
        self.inner
            .lock()
            .map(|g| g.state.as_ref().is_some_and(|s| !s.roster.is_empty()))
            .unwrap_or(false)
    }

    pub fn set_side(&self, side: DockSide) -> bool {
        if let Ok(mut g) = self.inner.lock() {
            if g.side != side {
                g.side = side;
                return true;
            }
        }
        false
    }

    pub fn set_composer_anchor(&self, anchor: Option<DockComposerAnchor>) -> bool {
        if let Ok(mut g) = self.inner.lock() {
            if g.composer_anchor != anchor {
                g.composer_anchor = anchor;
                return true;
            }
        }
        false
    }

    pub fn start_drag_session(&self) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(true));
        if let Ok(mut g) = self.inner.lock() {
            if let Some(prev) = g.drag_active.take() {
                prev.store(false, Ordering::Relaxed);
            }
            g.drag_active = Some(Arc::clone(&flag));
        }
        flag
    }

    pub fn stop_drag_session(&self) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(prev) = g.drag_active.take() {
                prev.store(false, Ordering::Relaxed);
            }
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.drag_active.as_ref().map(|f| f.load(Ordering::Relaxed)))
            .unwrap_or(false)
    }

    /// Publishes latest `BotDockState` from `main`.
    /// When `state` is `None` (sign-out) or `accountScope` changes, immediately increments
    /// `accountEpoch`, clears dropped files, hides surfaces, and returns orphaned staging files.
    pub fn publish_state(
        &self,
        next_state: Option<BotDockState>,
        now_ms: i64,
    ) -> DesktopResult<PublishStateOutcome> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;

        let prev_surface = guard.surface;
        let prev_scope = guard.state.as_ref().map(|s| s.account_scope.as_str());
        let next_scope = next_state.as_ref().map(|s| s.account_scope.as_str());
        let scope_changed = prev_scope != next_scope || next_state.is_none();

        let mut orphans = Vec::new();
        if scope_changed {
            guard.account_epoch += 1;
            guard.dropped_files.clear();
            for (_, (scope, sids)) in guard.pending_deliveries.drain() {
                for sid in sids {
                    orphans.push((scope.clone(), sid));
                }
            }
        }

        guard.state = next_state.map(BotDockState::normalized);
        let has_state = guard.state.is_some();

        if scope_changed
            || !has_state
            || !guard.settings.enabled
            || guard.surface == BotDockSurface::Off
            || guard.surface == BotDockSurface::Snoozed
        {
            guard.surface = resolve_resting_surface(&guard.settings, has_state, now_ms);
        }

        Ok(PublishStateOutcome {
            scope_changed,
            prev_surface,
            surface: guard.surface,
            orphan_staged: orphans,
        })
    }

    pub fn set_enabled(
        &self,
        enabled: bool,
        now_ms: i64,
    ) -> DesktopResult<(BotDockSurface, BotDockSurface)> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        let prev = guard.surface;
        guard.settings.enabled = enabled;
        if enabled {
            guard.settings.hidden_until = None;
        }
        save_botdock_settings(&self.settings_path, &guard.settings)?;
        let has_state = guard.state.is_some();
        guard.surface = resolve_resting_surface(&guard.settings, has_state, now_ms);
        Ok((prev, guard.surface))
    }

    pub fn snooze(
        &self,
        preset: SnoozePreset,
        now_ms: i64,
    ) -> DesktopResult<(i64, BotDockSurface, BotDockSurface)> {
        let until = compute_snooze_until(preset, now_ms);
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        let prev = guard.surface;
        guard.settings.hidden_until = Some(until);
        save_botdock_settings(&self.settings_path, &guard.settings)?;
        guard.surface = BotDockSurface::Snoozed;
        Ok((until, prev, guard.surface))
    }

    /// Periodic 30-second wake check: restores `Compact` automatically once `now_ms >= hidden_until`.
    pub fn check_snooze_wake(
        &self,
        now_ms: i64,
    ) -> DesktopResult<Option<(BotDockSurface, BotDockSurface)>> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        let Some(until) = guard.settings.hidden_until else {
            return Ok(None);
        };
        if now_ms < until {
            return Ok(None);
        }
        let prev = guard.surface;
        guard.settings.hidden_until = None;
        save_botdock_settings(&self.settings_path, &guard.settings)?;
        let has_state = guard.state.is_some();
        guard.surface = resolve_resting_surface(&guard.settings, has_state, now_ms);
        Ok(Some((prev, guard.surface)))
    }

    pub fn set_drag_invitation(&self, active: bool) -> DesktopResult<BotDockSurface> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        if !guard.settings.enabled
            || guard.state.is_none()
            || guard.surface == BotDockSurface::Snoozed
        {
            return Ok(guard.surface);
        }
        if active {
            if guard.surface == BotDockSurface::Compact {
                guard.surface = BotDockSurface::Invitation;
            }
        } else if guard.surface == BotDockSurface::Invitation {
            guard.surface = BotDockSurface::Compact;
        }
        Ok(guard.surface)
    }

    pub fn open_composer(&self) -> DesktopResult<(BotDockSurface, BotDockSurface)> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        let prev = guard.surface;
        if guard.settings.enabled && guard.state.is_some() {
            guard.surface = BotDockSurface::Composer;
        }
        Ok((prev, guard.surface))
    }

    /// Records that the composer closed itself because its window lost focus.
    pub fn note_composer_blur_close(&self) {
        if let Ok(mut at) = self.composer_blur_closed_at.lock() {
            *at = Some(Instant::now());
        }
    }

    /// Capsule click: opens the composer, or closes it when it is already open (or was just closed
    /// by the focus loss this very click caused).
    pub fn toggle_composer(&self) -> DesktopResult<(BotDockSurface, BotDockSurface)> {
        let just_blurred = self
            .composer_blur_closed_at
            .lock()
            .ok()
            .and_then(|mut at| at.take())
            .is_some_and(|at| at.elapsed() < COMPOSER_BLUR_TOGGLE_WINDOW);
        if self.current_surface() == BotDockSurface::Composer {
            return self.close_composer();
        }
        if just_blurred {
            let surface = self.current_surface();
            return Ok((surface, surface));
        }
        self.open_composer()
    }

    pub fn close_composer(&self) -> DesktopResult<(BotDockSurface, BotDockSurface)> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        let prev = guard.surface;
        // Staged files stay: the composer keeps its draft while closed, so its attachments must
        // still exist when it is reopened and sent. They clear on a successful send or sign-out.
        let has_state = guard.state.is_some();
        guard.surface = resolve_resting_surface(&guard.settings, has_state, now_unix_ms());
        Ok((prev, guard.surface))
    }

    /// Whether files are staged for the next send.
    pub fn has_staged_files(&self) -> bool {
        self.inner
            .lock()
            .map(|g| !g.dropped_files.is_empty())
            .unwrap_or(false)
    }

    /// Drops one staged file (its chip was removed in the composer).
    pub fn discard_dropped(&self, id: &str) -> DesktopResult<Vec<BotDockDroppedFilePublic>> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        guard.dropped_files.retain(|f| f.id != id);
        Ok(guard
            .dropped_files
            .iter()
            .map(|f| BotDockDroppedFilePublic {
                id: f.id.clone(),
                file_name: f.file_name.clone(),
                mime_type: f.mime_type.clone(),
                byte_size: f.byte_size,
            })
            .collect())
    }

    /// Records that the composer window was just shown.
    pub fn note_composer_opened(&self) {
        if let Ok(mut at) = self.composer_opened_at.lock() {
            *at = Some(Instant::now());
        }
    }

    /// Whether the composer opened so recently that a focus loss is activation churn (the app
    /// switching in after a drop from another app), not the person clicking away.
    pub fn composer_just_opened(&self) -> bool {
        self.composer_opened_at
            .lock()
            .ok()
            .and_then(|at| *at)
            .is_some_and(|at| at.elapsed() < COMPOSER_OPEN_GRACE)
    }

    pub fn accept_dropped_paths(
        &self,
        paths: &[PathBuf],
    ) -> DesktopResult<(BotDockSurface, Vec<BotDockDroppedFilePublic>)> {
        let ingested = ingest_dropped_paths(paths)?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        if guard.state.is_none() {
            return Err(DesktopError::new(
                "NOT_AUTHENTICATED",
                "Sign in before dropping files onto BotDock",
            ));
        }
        let prev = guard.surface;
        guard.dropped_files = ingested;
        guard.surface = BotDockSurface::Composer;
        let files = guard
            .dropped_files
            .iter()
            .map(|f| BotDockDroppedFilePublic {
                id: f.id.clone(),
                file_name: f.file_name.clone(),
                mime_type: f.mime_type.clone(),
                byte_size: f.byte_size,
            })
            .collect();
        Ok((prev, files))
    }

    /// Accepts a single raw-binary pasted file (zero JSON byte arrays) into the active composer batch,
    /// enforcing filename sanitization, magic-byte MIME sniffing, and the 10-file / 200 MiB cap.
    pub fn accept_inline_raw_file(
        &self,
        raw_file_name: &str,
        bytes: Vec<u8>,
    ) -> DesktopResult<BotDockDroppedFilePublic> {
        let file_name = validate_safe_file_name(raw_file_name)?;
        let byte_size = bytes.len() as u64;
        let mime_type = resolve_safe_mime(&file_name, &bytes);

        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        if guard.state.is_none() {
            return Err(DesktopError::new(
                "NOT_AUTHENTICATED",
                "Sign in before pasting files into BotDock",
            ));
        }
        if guard.dropped_files.len() >= MAX_BOTDOCK_DROP_FILES {
            return Err(DesktopError::invalid_input(format!(
                "BotDock supports at most {MAX_BOTDOCK_DROP_FILES} attachments per send"
            )));
        }
        let existing_bytes: u64 = guard.dropped_files.iter().map(|f| f.byte_size).sum();
        if existing_bytes.saturating_add(byte_size) > MAX_BOTDOCK_DROP_TOTAL_BYTES {
            return Err(DesktopError::invalid_input(
                "BotDock attachment batch exceeds 200 MiB limit",
            ));
        }

        let item = DroppedFileSummary {
            id: Uuid::new_v4().to_string(),
            file_name: file_name.clone(),
            mime_type: mime_type.clone(),
            byte_size,
            bytes,
        };
        let public = BotDockDroppedFilePublic {
            id: item.id.clone(),
            file_name,
            mime_type,
            byte_size,
        };
        guard.dropped_files.push(item);
        Ok(public)
    }

    pub fn persist_position(
        &self,
        pos: SavedDockPosition,
        displays: &[DisplayRect],
        primary: DisplayRect,
        height: i32,
    ) -> DesktopResult<ComputedDockBounds> {
        let bounds = compute_anchored_bounds(Some(pos), pos.width, height, displays, primary);
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        guard.capsule_width = bounds.width;
        guard.capsule_height = bounds.height;
        guard.settings.position = Some(SavedDockPosition {
            x: bounds.x,
            y: bounds.y,
            width: bounds.width,
        });
        save_botdock_settings(&self.settings_path, &guard.settings)?;
        Ok(bounds)
    }

    /// Validates target `botId` against active `roster`, stages all attached files under main's
    /// `accountScope` with magic-byte MIME verification, and builds `BotDockDeliverEvent`.
    pub fn prepare_send(
        &self,
        req: BotDockSendRequest,
        durable_store: &DurableSendStore,
    ) -> DesktopResult<BotDockDeliverEvent> {
        let (scope, epoch, selected_dropped) = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
            let state = guard
                .state
                .as_ref()
                .ok_or_else(|| DesktopError::new("NOT_AUTHENTICATED", "BotDock is signed out"))?;
            if !state.roster.iter().any(|b| b.id == req.bot_id) {
                return Err(DesktopError::invalid_input(
                    "Target Bot is not in active BotDock roster",
                ));
            }

            let dropped: Vec<DroppedFileSummary> = guard
                .dropped_files
                .iter()
                .filter(|f| req.dropped_ids.contains(&f.id))
                .cloned()
                .collect();
            (state.account_scope.clone(), guard.account_epoch, dropped)
        };

        if selected_dropped.len() > MAX_BOTDOCK_DROP_FILES {
            return Err(DesktopError::invalid_input(format!(
                "BotDock supports at most {MAX_BOTDOCK_DROP_FILES} attachments per send"
            )));
        }

        let mut total_bytes: u64 = 0;
        let mut staged_metas = Vec::with_capacity(selected_dropped.len());
        let mut staged_ids = Vec::with_capacity(selected_dropped.len());

        let stage_res: DesktopResult<()> = (|| {
            for f in &selected_dropped {
                total_bytes = total_bytes.saturating_add(f.byte_size);
                if total_bytes > MAX_BOTDOCK_DROP_TOTAL_BYTES {
                    return Err(DesktopError::invalid_input(
                        "BotDock attachment batch exceeds 200 MiB limit",
                    ));
                }
                let sid = Uuid::new_v4().to_string();
                let meta = durable_store.stage_file(&scope, &sid, &f.bytes)?;
                staged_ids.push(meta.staging_id.clone());
                staged_metas.push(BotDockStagedAttachmentMeta {
                    staging_id: meta.staging_id,
                    file_name: f.file_name.clone(),
                    mime_type: f.mime_type.clone(),
                    byte_size: meta.byte_size,
                });
            }
            Ok(())
        })();

        if let Err(err) = stage_res {
            for sid in &staged_ids {
                let _ = durable_store.discard_staged(&scope, sid);
            }
            return Err(err);
        }

        let delivery_id = Uuid::new_v4().to_string();
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        if guard.account_epoch != epoch {
            drop(guard);
            for sid in &staged_ids {
                let _ = durable_store.discard_staged(&scope, sid);
            }
            return Err(DesktopError::new(
                "ACCOUNT_CHANGED",
                "Account changed while preparing BotDock send",
            ));
        }
        guard
            .pending_deliveries
            .insert(delivery_id.clone(), (scope, staged_ids));

        Ok(BotDockDeliverEvent {
            nonce: format!("botdock-{delivery_id}"),
            delivery_id,
            account_epoch: epoch,
            bot_id: req.bot_id,
            mode: req.mode,
            content: req.content,
            bot_specified: req.bot_specified,
            staged_attachments: staged_metas,
        })
    }

    pub fn handle_delivery_reply(
        &self,
        reply: &BotDockDeliveryReply,
        durable_store: &DurableSendStore,
    ) -> DesktopResult<(BotDockSurface, BotDockSurface)> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("BotDock mutex poisoned"))?;
        let prev = guard.surface;
        let tracked = guard.pending_deliveries.remove(&reply.delivery_id);
        if !reply.ok {
            if let Some((scope, sids)) = tracked {
                for sid in sids {
                    let _ = durable_store.discard_staged(&scope, &sid);
                }
            }
            return Ok((prev, guard.surface));
        }

        guard.dropped_files.clear();
        let has_state = guard.state.is_some();
        guard.surface = resolve_resting_surface(&guard.settings, has_state, now_unix_ms());
        Ok((prev, guard.surface))
    }

    pub fn current_surface(&self) -> BotDockSurface {
        self.inner
            .lock()
            .map(|g| g.surface)
            .unwrap_or(BotDockSurface::Off)
    }

    pub fn current_locale(&self) -> String {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.state.as_ref().map(|s| s.locale.clone()))
            .unwrap_or_else(|| "zh-CN".to_string())
    }
}

fn resolve_resting_surface(
    settings: &BotDockSettings,
    has_state: bool,
    now_ms: i64,
) -> BotDockSurface {
    if !settings.enabled || !has_state {
        return BotDockSurface::Off;
    }
    if settings.hidden_until.is_some_and(|until| now_ms < until) {
        return BotDockSurface::Snoozed;
    }
    BotDockSurface::Compact
}

fn decode_percent_utf8(raw: &str) -> DesktopResult<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(val) = u8::from_str_radix(&raw[i + 1..i + 3], 16) {
                out.push(val);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).map_err(|_| {
        DesktopError::invalid_input("Invalid UTF-8 percent-encoded x-file-name header")
    })
}

fn ensure_botdock_surface_window(
    app: &AppHandle,
    _prefs: &PrefsStore,
    label: &str,
    surface_param: &str,
    focusable: bool,
    width: f64,
    height: f64,
) -> DesktopResult<WebviewWindow> {
    if let Some(existing) = app.get_webview_window(label) {
        return Ok(existing);
    }
    let url = format!("botdock.html?surface={surface_param}");
    let window_label = label.to_string();
    let win = build_overlay_panel_window(app, move |app| {
        WebviewWindowBuilder::new(app, window_label, WebviewUrl::App(url.into()))
            .title("BotDock")
            .inner_size(width, height)
            .decorations(false)
            .transparent(true)
            // The page draws its own shadow; the system one traces the window's alpha as a black outline.
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .visible(false)
            .focused(false)
            .accept_first_mouse(true)
            .build()
    })
    .map_err(|e| DesktopError::internal(format!("Failed to create BotDock {label}: {e}")))?;

    // No native glass backing: the windows are transparent and the page draws its own capsule/panel.
    // A window-sized backing would show as a stray translucent rectangle around the capsule.
    #[cfg(target_os = "macos")]
    let _ = macos_drag::configure_macos_botdock_window(&win, focusable);
    #[cfg(not(target_os = "macos"))]
    let _ = windows_drag::configure_windows_botdock_window(&win, focusable);

    // Auto-close composer smoothly when it loses focus (Spec 012 §4.2.2)
    if label == BOTDOCK_COMPOSER_LABEL {
        let app_clone = app.clone();
        win.on_window_event(move |event| {
            if let WindowEvent::Focused(false) = event {
                let handle = app_clone.clone();
                tauri::async_runtime::spawn(async move {
                    if let (Some(ctrl), Some(prefs_state)) = (
                        handle.try_state::<BotDockController>(),
                        handle.try_state::<PrefsStore>(),
                    ) {
                        // Switching to another app to fetch a file must not throw the draft away.
                        if ctrl.current_surface() == BotDockSurface::Composer
                            && !ctrl.composer_just_opened()
                            && !ctrl.has_staged_files()
                        {
                            ctrl.note_composer_blur_close();
                            if let Ok((prev, next)) = ctrl.close_composer() {
                                sync_botdock_surface_windows(&handle, &prefs_state, next, prev);
                            }
                        }
                    }
                });
            }
        });
    }

    Ok(win)
}

fn emit_dock_side(app: &AppHandle, side: DockSide) {
    if let Some(ctrl) = app.try_state::<BotDockController>() {
        ctrl.set_side(side);
    }
    for label in [BOTDOCK_CAPSULE_LABEL, BOTDOCK_INVITATION_LABEL] {
        if let Some(win) = app.get_webview_window(label) {
            let _ = win.emit("botdock:side", side);
        }
    }
}

fn emit_composer_anchor(app: &AppHandle, anchor: Option<DockComposerAnchor>) {
    let changed = app
        .try_state::<BotDockController>()
        .map(|ctrl| ctrl.set_composer_anchor(anchor))
        .unwrap_or(true);
    if !changed {
        return;
    }
    if let Some(capsule) = app.get_webview_window(BOTDOCK_CAPSULE_LABEL) {
        let _ = capsule.emit("botdock:composer-anchor", anchor);
    }
}

fn emit_composer_visible(app: &AppHandle, visible: bool) {
    if let Some(composer) = app.get_webview_window(BOTDOCK_COMPOSER_LABEL) {
        let _ = composer.emit("botdock:surface-visible", visible);
    }
}

/// Synchronizes visibility AND real multi-monitor anchored positions for all three BotDock surfaces.
/// Mirrors OutcomeGo: shows panels via non-activating ordering (`orderFrontRegardless` +
/// `makeKeyAndOrderFront:nil` on macOS) so clicking the capsule from any window, Space, or
/// full-screen app opens and focuses the composer right in place without switching back to the
/// main window's Space.
pub fn sync_botdock_surface_windows(
    app: &AppHandle,
    prefs: &PrefsStore,
    surface: BotDockSurface,
    prev_surface: BotDockSurface,
) {
    let show_capsule = surface == BotDockSurface::Compact || surface == BotDockSurface::Composer;
    let show_invitation = surface == BotDockSurface::Invitation;
    let show_composer = surface == BotDockSurface::Composer;

    let (displays, primary) = query_monitor_work_areas(app);
    let (cap_w, cap_h, saved_pos, is_dragging, has_roster, (comp_w, comp_h)) = app
        .try_state::<BotDockController>()
        .map(|c| {
            let (w, h, p) = c.capsule_dimensions();
            (
                w,
                h,
                p,
                c.is_dragging(),
                c.has_roster(),
                c.composer_dimensions(),
            )
        })
        .unwrap_or((
            DEFAULT_CAPSULE_WIDTH,
            DEFAULT_CAPSULE_HEIGHT,
            None,
            false,
            false,
            (COMPOSER_WIDTH, COMPOSER_HEIGHT),
        ));

    let capsule_bounds = compute_anchored_bounds(saved_pos, cap_w, cap_h, &displays, primary);

    if show_capsule {
        if let Ok(win) = ensure_botdock_surface_window(
            app,
            prefs,
            BOTDOCK_CAPSULE_LABEL,
            "dock",
            false,
            capsule_bounds.width as f64,
            capsule_bounds.height as f64,
        ) {
            let _ = win.set_size(Size::Logical(LogicalSize::new(
                capsule_bounds.width as f64,
                capsule_bounds.height as f64,
            )));
            // Never snap the capsule or flip its side back while the user is actively dragging it
            if !is_dragging {
                let _ = win.set_position(Position::Logical(LogicalPosition::new(
                    capsule_bounds.x as f64,
                    capsule_bounds.y as f64,
                )));
                emit_dock_side(app, capsule_bounds.side);
            }
            if !win.is_visible().unwrap_or(false) {
                show_overlay_panel_inactive(&win);
            }
        }
        // Pre-warm the hidden composer window (like OutcomeGo's warmSurfaces) so clicking the
        // capsule from any window/full-screen app opens the dialog instantaneously.
        if has_roster && app.get_webview_window(BOTDOCK_COMPOSER_LABEL).is_none() {
            let _ = ensure_botdock_surface_window(
                app,
                prefs,
                BOTDOCK_COMPOSER_LABEL,
                "composer",
                true,
                comp_w as f64,
                comp_h as f64,
            );
        }
    } else if let Some(win) = app.get_webview_window(BOTDOCK_CAPSULE_LABEL) {
        let _ = win.hide();
    }

    if show_invitation {
        if let Ok(win) = ensure_botdock_surface_window(
            app,
            prefs,
            BOTDOCK_INVITATION_LABEL,
            "invitation",
            false,
            INVITATION_WIDTH as f64,
            INVITATION_HEIGHT as f64,
        ) {
            // Center invitation on the capsule and clamp inside display work_area
            let inv_bounds = compute_anchored_bounds(
                Some(SavedDockPosition {
                    x: capsule_bounds.x + (capsule_bounds.width - INVITATION_WIDTH) / 2,
                    y: capsule_bounds.y + (capsule_bounds.height - INVITATION_HEIGHT) / 2,
                    width: INVITATION_WIDTH,
                }),
                INVITATION_WIDTH,
                INVITATION_HEIGHT,
                &displays,
                primary,
            );
            let _ = win.set_position(Position::Logical(LogicalPosition::new(
                inv_bounds.x as f64,
                inv_bounds.y as f64,
            )));
            emit_dock_side(app, capsule_bounds.side);
            if !win.is_visible().unwrap_or(false) {
                show_overlay_panel_inactive(&win);
            }
        }
    } else if let Some(win) = app.get_webview_window(BOTDOCK_INVITATION_LABEL) {
        let _ = win.hide();
    }

    if show_composer {
        if let Ok(win) = ensure_botdock_surface_window(
            app,
            prefs,
            BOTDOCK_COMPOSER_LABEL,
            "composer",
            true,
            comp_w as f64,
            comp_h as f64,
        ) {
            let comp_bounds =
                place_dock_composer(&capsule_bounds, comp_w, comp_h, &displays, primary);
            let _ = win.set_size(Size::Logical(LogicalSize::new(
                comp_bounds.width as f64,
                comp_bounds.height as f64,
            )));
            let _ = win.set_position(Position::Logical(LogicalPosition::new(
                comp_bounds.x as f64,
                comp_bounds.y as f64,
            )));
            emit_composer_anchor(app, Some(capsule_bounds.composer_anchor_flags()));
            // Focus ONLY when entering Composer — never repeatedly on snapshot refresh ticks, and
            // never activate NSApp (which would switch Spaces back to the main window on macOS).
            if prev_surface != BotDockSurface::Composer {
                emit_composer_visible(app, true);
                if let Some(ctrl) = app.try_state::<BotDockController>() {
                    ctrl.note_composer_opened();
                }
                show_and_focus_overlay_panel(&win);
            } else if !win.is_visible().unwrap_or(false) {
                emit_composer_visible(app, true);
                show_overlay_panel_inactive(&win);
            }
        }
    } else {
        if let Some(win) = app.get_webview_window(BOTDOCK_COMPOSER_LABEL) {
            if prev_surface == BotDockSurface::Composer || win.is_visible().unwrap_or(false) {
                emit_composer_visible(app, false);
                let _ = win.hide();
            }
        }
        emit_composer_anchor(app, None);
    }
}

/// Handles native OS right-click menu selections emitted via `app.on_menu_event`.
pub fn handle_native_menu_action(app: &AppHandle, menu_id: &str) -> bool {
    let (Some(ctrl), Some(prefs)) = (
        app.try_state::<BotDockController>(),
        app.try_state::<PrefsStore>(),
    ) else {
        return false;
    };

    match menu_id {
        MENU_ID_OPEN_APP => {
            focus_main_window(app);
            true
        }
        MENU_ID_SNOOZE_5M => {
            if let Ok((_u, prev, next)) = ctrl.snooze(SnoozePreset::FiveMinutes, now_unix_ms()) {
                sync_botdock_surface_windows(app, &prefs, next, prev);
            }
            true
        }
        MENU_ID_SNOOZE_30M => {
            if let Ok((_u, prev, next)) = ctrl.snooze(SnoozePreset::ThirtyMinutes, now_unix_ms()) {
                sync_botdock_surface_windows(app, &prefs, next, prev);
            }
            true
        }
        MENU_ID_SNOOZE_1H => {
            if let Ok((_u, prev, next)) = ctrl.snooze(SnoozePreset::OneHour, now_unix_ms()) {
                sync_botdock_surface_windows(app, &prefs, next, prev);
            }
            true
        }
        MENU_ID_SNOOZE_TODAY => {
            if let Ok((_u, prev, next)) = ctrl.snooze(SnoozePreset::Today, now_unix_ms()) {
                sync_botdock_surface_windows(app, &prefs, next, prev);
            }
            true
        }
        MENU_ID_DISABLE => {
            if let Ok((prev, next)) = ctrl.set_enabled(false, now_unix_ms()) {
                sync_botdock_surface_windows(app, &prefs, next, prev);
            }
            true
        }
        _ => false,
    }
}

/// Called when `main` closes or is destroyed so BotDock immediately clears & hides.
pub fn reset_botdock_on_main_lifecycle(app: &AppHandle) {
    if let (Some(ctrl), Some(durable), Some(prefs)) = (
        app.try_state::<BotDockController>(),
        app.try_state::<DurableSendStore>(),
        app.try_state::<PrefsStore>(),
    ) {
        if let Ok(outcome) = ctrl.publish_state(None, now_unix_ms()) {
            for (scope, sid) in outcome.orphan_staged {
                let _ = durable.discard_staged(&scope, &sid);
            }
            sync_botdock_surface_windows(app, &prefs, outcome.surface, outcome.prev_surface);
        }
    }
}

const ALL_BOTDOCK_LABELS: &[&str] = &[
    BOTDOCK_CAPSULE_LABEL,
    BOTDOCK_INVITATION_LABEL,
    BOTDOCK_COMPOSER_LABEL,
];

#[tauri::command]
pub async fn botdock_publish_state(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    durable_store: State<'_, DurableSendStore>,
    prefs: State<'_, PrefsStore>,
    state: Option<BotDockState>,
) -> DesktopResult<BotDockSurface> {
    ensure_main_window(&window, "botdock_publish_state")?;
    let outcome = controller.publish_state(state, now_unix_ms())?;
    for (scope, sid) in outcome.orphan_staged {
        let _ = durable_store.discard_staged(&scope, &sid);
    }
    sync_botdock_surface_windows(&app, &prefs, outcome.surface, outcome.prev_surface);
    if let Ok(snap) = controller.snapshot() {
        for label in ALL_BOTDOCK_LABELS {
            if let Some(w) = app.get_webview_window(label) {
                let _ = w.emit("botdock:state", &snap);
            }
        }
    }
    Ok(outcome.surface)
}

#[tauri::command]
pub async fn botdock_set_enabled(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    prefs: State<'_, PrefsStore>,
    enabled: bool,
) -> DesktopResult<BotDockSurface> {
    ensure_main_window(&window, "botdock_set_enabled")?;
    let (prev, surface) = controller.set_enabled(enabled, now_unix_ms())?;
    sync_botdock_surface_windows(&app, &prefs, surface, prev);
    Ok(surface)
}

#[tauri::command]
pub async fn botdock_drag_hint(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    prefs: State<'_, PrefsStore>,
    active: bool,
) -> DesktopResult<BotDockSurface> {
    ensure_main_window(&window, "botdock_drag_hint")?;
    let prev = controller.current_surface();
    let surface = controller.set_drag_invitation(active)?;
    sync_botdock_surface_windows(&app, &prefs, surface, prev);
    Ok(surface)
}

#[tauri::command]
pub fn botdock_notify_arrival(
    window: WebviewWindow,
    app: AppHandle,
    bot_id: String,
) -> DesktopResult<()> {
    ensure_main_window(&window, "botdock_notify_arrival")?;
    if let Some(capsule) = app.get_webview_window(BOTDOCK_CAPSULE_LABEL) {
        let _ = capsule.emit(
            "botdock:message-arrival",
            serde_json::json!({ "botId": bot_id }),
        );
    }
    Ok(())
}

#[tauri::command]
pub fn botdock_get_state(
    window: WebviewWindow,
    controller: State<'_, BotDockController>,
) -> DesktopResult<BotDockSnapshotView> {
    ensure_window_in(&window, ALL_BOTDOCK_LABELS, "botdock_get_state")?;
    controller.snapshot()
}

#[tauri::command]
pub fn botdock_resize(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    width: i32,
    height: i32,
) -> DesktopResult<ComputedDockBounds> {
    ensure_window_in(&window, ALL_BOTDOCK_LABELS, "botdock_resize")?;
    let (displays, primary) = query_monitor_work_areas(&app);
    if window.label() == BOTDOCK_COMPOSER_LABEL {
        // The composer window follows its panel, kept against the capsule on the same side.
        controller.set_composer_dimensions(width, height);
        let (cap_w, cap_h, saved_pos) = controller.capsule_dimensions();
        let capsule = compute_anchored_bounds(saved_pos, cap_w, cap_h, &displays, primary);
        let bounds = place_dock_composer(&capsule, width, height, &displays, primary);
        let _ = window.set_size(Size::Logical(LogicalSize::new(
            bounds.width as f64,
            bounds.height as f64,
        )));
        let _ = window.set_position(Position::Logical(LogicalPosition::new(
            bounds.x as f64,
            bounds.y as f64,
        )));
        if controller.current_surface() == BotDockSurface::Composer {
            emit_composer_anchor(&app, Some(capsule.composer_anchor_flags()));
        }
        return Ok(bounds);
    }
    let snap = controller.snapshot()?;
    let bounds = compute_anchored_bounds(snap.settings.position, width, height, &displays, primary);
    if window.label() == BOTDOCK_CAPSULE_LABEL {
        controller.set_capsule_dimensions(bounds.width, bounds.height);
    }
    let _ = window.set_size(Size::Logical(LogicalSize::new(
        bounds.width as f64,
        bounds.height as f64,
    )));
    if window.label() == BOTDOCK_CAPSULE_LABEL && !controller.is_dragging() {
        let _ = window.set_position(Position::Logical(LogicalPosition::new(
            bounds.x as f64,
            bounds.y as f64,
        )));
        emit_dock_side(&app, bounds.side);
        if controller.current_surface() == BotDockSurface::Composer {
            let (comp_w, comp_h) = controller.composer_dimensions();
            let comp_bounds = place_dock_composer(&bounds, comp_w, comp_h, &displays, primary);
            if let Some(comp_win) = app.get_webview_window(BOTDOCK_COMPOSER_LABEL) {
                let _ = comp_win.set_position(Position::Logical(LogicalPosition::new(
                    comp_bounds.x as f64,
                    comp_bounds.y as f64,
                )));
            }
            emit_composer_anchor(&app, Some(bounds.composer_anchor_flags()));
        }
    }
    Ok(bounds)
}

#[tauri::command]
pub async fn botdock_file_hover(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    prefs: State<'_, PrefsStore>,
    hovering: bool,
) -> DesktopResult<BotDockSurface> {
    ensure_window_in(
        &window,
        &[BOTDOCK_CAPSULE_LABEL, BOTDOCK_INVITATION_LABEL],
        "botdock_file_hover",
    )?;
    let prev = controller.current_surface();
    let surface = controller.set_drag_invitation(hovering)?;
    sync_botdock_surface_windows(&app, &prefs, surface, prev);
    Ok(surface)
}

#[tauri::command]
pub async fn botdock_open(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    prefs: State<'_, PrefsStore>,
    bot_id: Option<String>,
) -> DesktopResult<()> {
    ensure_window_in(&window, ALL_BOTDOCK_LABELS, "botdock_open")?;
    if let Some(id) = bot_id {
        if controller.current_surface() == BotDockSurface::Composer {
            if let Ok((prev, next)) = controller.close_composer() {
                sync_botdock_surface_windows(&app, &prefs, next, prev);
            }
        }
        focus_main_window(&app);
        if let Some(main_win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            let _ = main_win.emit(
                "botdock:navigate",
                serde_json::json!({ "section": "chat", "botId": id }),
            );
        }
    } else {
        let (prev, surface) = controller.toggle_composer()?;
        sync_botdock_surface_windows(&app, &prefs, surface, prev);
    }
    Ok(())
}

#[tauri::command]
pub fn botdock_open_goals(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    prefs: State<'_, PrefsStore>,
) -> DesktopResult<()> {
    ensure_window_in(&window, ALL_BOTDOCK_LABELS, "botdock_open_goals")?;
    if controller.current_surface() == BotDockSurface::Composer {
        if let Ok((prev, next)) = controller.close_composer() {
            sync_botdock_surface_windows(&app, &prefs, next, prev);
        }
    }
    focus_main_window(&app);
    if let Some(main_win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = main_win.emit(
            "botdock:navigate",
            serde_json::json!({ "section": "outcomes" }),
        );
    }
    Ok(())
}

#[tauri::command]
pub fn botdock_focus_app(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    prefs: State<'_, PrefsStore>,
) -> DesktopResult<()> {
    ensure_window_in(&window, ALL_BOTDOCK_LABELS, "botdock_focus_app")?;
    if controller.current_surface() == BotDockSurface::Composer {
        if let Ok((prev, next)) = controller.close_composer() {
            sync_botdock_surface_windows(&app, &prefs, next, prev);
        }
    }
    focus_main_window(&app);
    Ok(())
}

#[tauri::command]
pub async fn botdock_dropped_files(
    window: WebviewWindow,
    app: AppHandle,
    paths: Vec<String>,
) -> DesktopResult<Vec<BotDockDroppedFilePublic>> {
    ensure_window_in(&window, ALL_BOTDOCK_LABELS, "botdock_dropped_files")?;
    let path_bufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let app_for_task = app.clone();
    let (prev, files) = tokio::task::spawn_blocking(move || {
        let ctrl = app_for_task
            .try_state::<BotDockController>()
            .ok_or_else(|| DesktopError::internal("BotDockController unavailable"))?;
        ctrl.accept_dropped_paths(&path_bufs)
    })
    .await
    .map_err(|e| DesktopError::internal(format!("BotDock drop worker failed: {e}")))??;

    if let Some(prefs) = app.try_state::<PrefsStore>() {
        sync_botdock_surface_windows(&app, &prefs, BotDockSurface::Composer, prev);
    }
    if let Some(comp) = app.get_webview_window(BOTDOCK_COMPOSER_LABEL) {
        let _ = comp.emit("botdock:dropped-files", &files);
    }
    Ok(files)
}

/// Zero-JSON raw binary IPC endpoint for pasted attachments in `botdock-composer`
/// (replaces JSON byte arrays completely; obeys Spec 012 Req 3.2 & 5.5).
#[tauri::command]
pub async fn botdock_stage_inline_file(
    window: WebviewWindow,
    controller: State<'_, BotDockController>,
    req: Request<'_>,
) -> DesktopResult<BotDockDroppedFilePublic> {
    ensure_window_in(
        &window,
        &[BOTDOCK_COMPOSER_LABEL, BOTDOCK_INVITATION_LABEL],
        "botdock_stage_inline_file",
    )?;
    let raw_name = req
        .headers()
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| DesktopError::invalid_input("Missing x-file-name header"))?;
    let file_name = decode_percent_utf8(raw_name)?;
    let InvokeBody::Raw(bytes) = req.body() else {
        return Err(DesktopError::invalid_input(
            "Expected raw binary payload for botdock_stage_inline_file",
        ));
    };
    controller.accept_inline_raw_file(&file_name, bytes.clone())
}

#[tauri::command]
pub fn botdock_discard_dropped(
    window: WebviewWindow,
    controller: State<'_, BotDockController>,
    id: String,
) -> DesktopResult<Vec<BotDockDroppedFilePublic>> {
    ensure_window_in(
        &window,
        &[BOTDOCK_COMPOSER_LABEL],
        "botdock_discard_dropped",
    )?;
    controller.discard_dropped(&id)
}

#[tauri::command]
pub async fn botdock_composer_close(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    prefs: State<'_, PrefsStore>,
) -> DesktopResult<BotDockSurface> {
    ensure_window_in(&window, ALL_BOTDOCK_LABELS, "botdock_composer_close")?;
    let (prev, surface) = controller.close_composer()?;
    sync_botdock_surface_windows(&app, &prefs, surface, prev);
    Ok(surface)
}

#[tauri::command]
pub async fn botdock_send(
    window: WebviewWindow,
    app: AppHandle,
    request: BotDockSendRequest,
) -> DesktopResult<BotDockDeliverEvent> {
    ensure_window_in(&window, &[BOTDOCK_COMPOSER_LABEL], "botdock_send")?;
    let app_for_task = app.clone();
    let deliver = tokio::task::spawn_blocking(move || {
        let ctrl = app_for_task
            .try_state::<BotDockController>()
            .ok_or_else(|| DesktopError::internal("BotDockController unavailable"))?;
        let durable = app_for_task
            .try_state::<DurableSendStore>()
            .ok_or_else(|| DesktopError::internal("DurableSendStore unavailable"))?;
        ctrl.prepare_send(request, &durable)
    })
    .await
    .map_err(|e| DesktopError::internal(format!("BotDock send worker failed: {e}")))??;

    if let Some(main_win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = main_win.emit("botdock:deliver", &deliver);
    }
    Ok(deliver)
}

#[tauri::command]
pub async fn botdock_reply_delivery(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    durable_store: State<'_, DurableSendStore>,
    prefs: State<'_, PrefsStore>,
    reply: BotDockDeliveryReply,
) -> DesktopResult<BotDockSurface> {
    ensure_main_window(&window, "botdock_reply_delivery")?;
    let (prev, surface) = controller.handle_delivery_reply(&reply, &durable_store)?;
    sync_botdock_surface_windows(&app, &prefs, surface, prev);
    if let Some(comp) = app.get_webview_window(BOTDOCK_COMPOSER_LABEL) {
        let _ = comp.emit("botdock:delivery-result", &reply);
    }
    Ok(surface)
}

/// Starts smooth 8ms cursor polling drag on `botdock-capsule` (30s safety timeout;
/// avoids Windows titlebar drag system menu glitches). Mirrors OutcomeGo by refusing to drag
/// while expanded (composer / invitation open) and dynamically mirroring the mascot side as it
/// crosses the display midpoint.
#[tauri::command]
pub fn botdock_drag_start(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    offset_x: f64,
    offset_y: f64,
) -> DesktopResult<()> {
    ensure_window_in(&window, &[BOTDOCK_CAPSULE_LABEL], "botdock_drag_start")?;
    if controller.current_surface() != BotDockSurface::Compact {
        return Ok(());
    }
    let flag = controller.start_drag_session();
    let started = Instant::now();
    let cap_win = window.clone();
    let (cap_w, cap_h, _) = controller.capsule_dimensions();
    let (displays, primary) = query_monitor_work_areas(&app);

    tauri::async_runtime::spawn(async move {
        while flag.load(Ordering::Relaxed)
            && started.elapsed() < Duration::from_secs(DRAG_POLL_TIMEOUT_SECS)
        {
            if let Ok(cursor) = app.cursor_position() {
                let scale = cap_win.scale_factor().unwrap_or(1.0).max(0.5);
                let next_x = (cursor.x / scale) - offset_x;
                let next_y = (cursor.y / scale) - offset_y;
                let _ =
                    cap_win.set_position(Position::Logical(LogicalPosition::new(next_x, next_y)));
                let side = resolve_dock_side_for_rect(
                    next_x.round() as i32,
                    next_y.round() as i32,
                    cap_w,
                    cap_h,
                    &displays,
                    primary,
                );
                if let Some(ctrl) = app.try_state::<BotDockController>() {
                    if ctrl.set_side(side) {
                        let _ = cap_win.emit("botdock:side", side);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(DRAG_POLL_INTERVAL_MS)).await;
        }
        flag.store(false, Ordering::Relaxed);
    });
    Ok(())
}

#[tauri::command]
pub fn botdock_drag_end(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
) -> DesktopResult<ComputedDockBounds> {
    ensure_window_in(&window, &[BOTDOCK_CAPSULE_LABEL], "botdock_drag_end")?;
    controller.stop_drag_session();
    let (displays, primary) = query_monitor_work_areas(&app);
    let scale = window.scale_factor().unwrap_or(1.0).max(0.5);
    let pos = window
        .outer_position()
        .map(|p| {
            (
                (p.x as f64 / scale).round() as i32,
                (p.y as f64 / scale).round() as i32,
            )
        })
        .unwrap_or((
            primary.x + primary.width - DEFAULT_CAPSULE_WIDTH - 16,
            primary.y + primary.height - DEFAULT_CAPSULE_HEIGHT - 16,
        ));
    let (width, height) = window
        .outer_size()
        .map(|s| {
            (
                (s.width as f64 / scale).round() as i32,
                (s.height as f64 / scale).round() as i32,
            )
        })
        .unwrap_or((DEFAULT_CAPSULE_WIDTH, DEFAULT_CAPSULE_HEIGHT));

    let bounds = controller.persist_position(
        SavedDockPosition {
            x: pos.0,
            y: pos.1,
            width,
        },
        &displays,
        primary,
        height,
    )?;
    let _ = window.set_position(Position::Logical(LogicalPosition::new(
        bounds.x as f64,
        bounds.y as f64,
    )));
    emit_dock_side(&app, bounds.side);
    Ok(bounds)
}

/// Pops up a native OS bilingual context menu (`Menu::popup`) so it is never clipped by the
/// 44px capsule bounds, or executes a direct context action in tests.
#[tauri::command]
pub async fn botdock_context_menu(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, BotDockController>,
    prefs: State<'_, PrefsStore>,
    payload: BotDockContextAction,
) -> DesktopResult<BotDockSurface> {
    ensure_window_in(&window, &[BOTDOCK_CAPSULE_LABEL], "botdock_context_menu")?;
    match payload.action.as_str() {
        "show_menu" => {
            let is_en = controller.current_locale() == "en-US";
            let open_item = MenuItemBuilder::with_id(
                MENU_ID_OPEN_APP,
                if is_en {
                    "Open BotSeat"
                } else {
                    "打开 BotSeat"
                },
            )
            .build(&app)
            .map_err(|e| DesktopError::internal(format!("Menu build error: {e}")))?;
            let sep1 = PredefinedMenuItem::separator(&app)
                .map_err(|e| DesktopError::internal(format!("Menu sep error: {e}")))?;
            let s5 = MenuItemBuilder::with_id(
                MENU_ID_SNOOZE_5M,
                if is_en {
                    "Hide for 5 minutes"
                } else {
                    "隐藏 5 分钟"
                },
            )
            .build(&app)
            .map_err(|e| DesktopError::internal(format!("Menu build error: {e}")))?;
            let s30 = MenuItemBuilder::with_id(
                MENU_ID_SNOOZE_30M,
                if is_en {
                    "Hide for 30 minutes"
                } else {
                    "隐藏 30 分钟"
                },
            )
            .build(&app)
            .map_err(|e| DesktopError::internal(format!("Menu build error: {e}")))?;
            let s60 = MenuItemBuilder::with_id(
                MENU_ID_SNOOZE_1H,
                if is_en {
                    "Hide for 1 hour"
                } else {
                    "隐藏 1 小时"
                },
            )
            .build(&app)
            .map_err(|e| DesktopError::internal(format!("Menu build error: {e}")))?;
            let stoday = MenuItemBuilder::with_id(
                MENU_ID_SNOOZE_TODAY,
                if is_en {
                    "Hide until tomorrow"
                } else {
                    "今天隐藏（至次日零点）"
                },
            )
            .build(&app)
            .map_err(|e| DesktopError::internal(format!("Menu build error: {e}")))?;
            let sep2 = PredefinedMenuItem::separator(&app)
                .map_err(|e| DesktopError::internal(format!("Menu sep error: {e}")))?;
            let disable = MenuItemBuilder::with_id(
                MENU_ID_DISABLE,
                if is_en {
                    "Turn off BotDock"
                } else {
                    "关闭机器人浮窗"
                },
            )
            .build(&app)
            .map_err(|e| DesktopError::internal(format!("Menu build error: {e}")))?;

            let menu = MenuBuilder::new(&app)
                .items(&[&open_item, &sep1, &s5, &s30, &s60, &stoday, &sep2, &disable])
                .build()
                .map_err(|e| DesktopError::internal(format!("Popup menu build error: {e}")))?;
            let _ = window.popup_menu(&menu);
            Ok(controller.current_surface())
        }
        "open_app" => {
            focus_main_window(&app);
            Ok(controller.current_surface())
        }
        "snooze" => {
            let preset = payload.snooze.unwrap_or(SnoozePreset::ThirtyMinutes);
            let (_until, prev, surface) = controller.snooze(preset, now_unix_ms())?;
            sync_botdock_surface_windows(&app, &prefs, surface, prev);
            Ok(surface)
        }
        "disable" => {
            let (prev, surface) = controller.set_enabled(false, now_unix_ms())?;
            sync_botdock_surface_windows(&app, &prefs, surface, prev);
            Ok(surface)
        }
        other => Err(DesktopError::invalid_input(format!(
            "Unsupported BotDock context menu action: {other}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use self::global_drag::{prepare_file_promise_dir, sniff_image_mime};
    use self::model::{BotDockBot, BotDockOutcomeCounts, BotDockRosterBot, DockSide};
    use super::*;
    use tempfile::tempdir;

    fn sample_state(scope: &str) -> BotDockState {
        BotDockState {
            account_scope: scope.to_string(),
            locale: "zh-CN".to_string(),
            appearance: "light".to_string(),
            bots: vec![BotDockBot {
                id: "bot-atlas".to_string(),
                name: "Atlas".to_string(),
                messages: 2,
                goals: 1,
                running: true,
                channel_id: Some("chan-atlas".to_string()),
                icon: None,
                color: None,
                avatar_data_url: None,
            }],
            roster: vec![BotDockRosterBot {
                id: "bot-atlas".to_string(),
                name: "Atlas".to_string(),
                title: Some("PM".to_string()),
                is_primary: true,
                channel_id: Some("chan-atlas".to_string()),
                icon: None,
                color: None,
                avatar_data_url: None,
            }],
            outcomes: Some(BotDockOutcomeCounts {
                action: 2,
                review: 1,
            }),
            any_running: true,
        }
    }

    #[test]
    fn computes_inward_anchored_bounds_and_recovers_when_secondary_display_unplugged() {
        let primary = DisplayRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let secondary = DisplayRect {
            x: 1920,
            y: 0,
            width: 1440,
            height: 900,
        };

        let saved_right = SavedDockPosition {
            x: 1700,
            y: 980,
            width: 180,
        };
        let expanded =
            compute_anchored_bounds(Some(saved_right), 260, 44, &[primary, secondary], primary);
        assert_eq!(expanded.side, DockSide::Right);
        assert_eq!(
            expanded.x + expanded.width,
            saved_right.x + saved_right.width
        );

        let saved_left = SavedDockPosition {
            x: 40,
            y: 120,
            width: 160,
        };
        let expanded_left = compute_anchored_bounds(Some(saved_left), 240, 44, &[primary], primary);
        assert_eq!(expanded_left.side, DockSide::Left);
        assert_eq!(expanded_left.x, 40);

        let saved_secondary = SavedDockPosition {
            x: 2800,
            y: 700,
            width: 200,
        };
        let recovered =
            compute_anchored_bounds(Some(saved_secondary), 200, 44, &[primary], primary);
        assert!(recovered.x >= primary.x && recovered.x + recovered.width <= primary.width);
        assert!(recovered.y >= primary.y && recovered.y + recovered.height <= primary.height);
    }

    #[test]
    fn staged_files_survive_closing_the_composer_and_a_send_carries_only_named_ids() {
        let dir = tempdir().unwrap();
        let durable = DurableSendStore::new(dir.path().to_path_buf());
        let ctrl = BotDockController::new(dir.path().join("botdock-settings.json"));
        let t0 = 1_766_400_000_000i64;
        ctrl.publish_state(Some(sample_state("scope-a")), t0)
            .unwrap();
        ctrl.set_enabled(true, t0).unwrap();

        let png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2];
        let kept = ctrl
            .accept_inline_raw_file("kept.png", png.clone())
            .unwrap();
        let removed = ctrl.accept_inline_raw_file("gone.png", png).unwrap();
        assert!(ctrl.has_staged_files());

        // Closing (Esc, or focus loss) keeps the staged files: the draft is still on screen.
        ctrl.open_composer().unwrap();
        ctrl.close_composer().unwrap();
        assert!(ctrl.has_staged_files());

        // A removed chip is gone for good.
        let left = ctrl.discard_dropped(&removed.id).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, kept.id);

        // A send carries exactly the ids it names: none named means none attached.
        let text_only = ctrl
            .prepare_send(
                BotDockSendRequest {
                    bot_id: "bot-atlas".to_string(),
                    mode: BotDockSendMode::Chat,
                    content: "just text".to_string(),
                    dropped_ids: vec![],
                    bot_specified: false,
                },
                &durable,
            )
            .unwrap();
        assert!(text_only.staged_attachments.is_empty());
        let with_file = ctrl
            .prepare_send(
                BotDockSendRequest {
                    bot_id: "bot-atlas".to_string(),
                    mode: BotDockSendMode::Chat,
                    content: "with file".to_string(),
                    dropped_ids: vec![kept.id, removed.id],
                    bot_specified: false,
                },
                &durable,
            )
            .unwrap();
        assert_eq!(with_file.staged_attachments.len(), 1);
        assert_eq!(with_file.staged_attachments[0].file_name, "kept.png");
    }

    #[test]
    fn capsule_click_toggles_the_composer_and_a_blur_close_is_not_reopened() {
        let dir = tempdir().unwrap();
        let ctrl = BotDockController::new(dir.path().join("botdock-settings.json"));
        let t0 = 1_766_400_000_000i64;
        ctrl.publish_state(Some(sample_state("scope-a")), t0)
            .unwrap();
        ctrl.set_enabled(true, t0).unwrap();

        assert_eq!(ctrl.toggle_composer().unwrap().1, BotDockSurface::Composer);
        assert_eq!(ctrl.toggle_composer().unwrap().1, BotDockSurface::Compact);

        // The click that made the composer lose focus closes it; it must not reopen it.
        ctrl.toggle_composer().unwrap();
        ctrl.note_composer_blur_close();
        ctrl.close_composer().unwrap();
        assert_eq!(ctrl.toggle_composer().unwrap().1, BotDockSurface::Compact);
        // The next click opens it again.
        assert_eq!(ctrl.toggle_composer().unwrap().1, BotDockSurface::Composer);

        // Focus churn right after opening is ignored.
        ctrl.note_composer_opened();
        assert!(ctrl.composer_just_opened());
    }

    #[test]
    fn sniffs_real_image_magic_bytes_and_blocks_symlinks_and_forged_extensions() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00];
        assert_eq!(sniff_image_mime(&png), Some("image/png"));
        assert_eq!(resolve_safe_mime("photo.png", &png), "image/png");

        assert_eq!(
            sniff_image_mime(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("image/jpeg")
        );
        assert_eq!(sniff_image_mime(b"GIF89a..."), Some("image/gif"));
        assert_eq!(sniff_image_mime(b"RIFF1234WEBP"), Some("image/webp"));

        assert_eq!(sniff_image_mime(b"#!/bin/sh\necho hi"), None);
        assert_eq!(
            resolve_safe_mime("evil.png", b"#!/bin/sh\necho hi"),
            "application/octet-stream"
        );

        let dir = tempdir().unwrap();
        let promise_dir = prepare_file_promise_dir(dir.path()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&promise_dir)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o700);
        }

        let target = dir.path().join("real.txt");
        std::fs::write(&target, b"hello").unwrap();
        #[cfg(unix)]
        {
            let link = dir.path().join("link.txt");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let err = ingest_dropped_paths(&[link]).unwrap_err();
            assert_eq!(err.code, "INVALID_INPUT");
        }

        let many: Vec<PathBuf> = (0..11).map(|_| target.clone()).collect();
        assert!(ingest_dropped_paths(&many).is_err());

        let ok = ingest_dropped_paths(&[target]).unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].file_name, "real.txt");
    }

    #[test]
    fn persists_timed_snooze_stages_raw_paste_and_clears_staging_on_rejection_or_signout() {
        let dir = tempdir().unwrap();
        let settings_path = dir.path().join("botdock-settings.json");
        let durable = DurableSendStore::new(dir.path().to_path_buf());
        let ctrl = BotDockController::new(settings_path.clone());
        let t0 = 1_766_400_000_000i64;

        ctrl.publish_state(Some(sample_state("scope-a")), t0)
            .unwrap();
        let (_prev, surf0) = ctrl.set_enabled(true, t0).unwrap();
        assert_eq!(surf0, BotDockSurface::Compact);

        let (until, _prev, surf) = ctrl.snooze(SnoozePreset::ThirtyMinutes, t0).unwrap();
        assert_eq!(until, t0 + 30 * 60 * 1_000);
        assert_eq!(surf, BotDockSurface::Snoozed);

        let restarted = BotDockController::new(settings_path);
        restarted
            .publish_state(Some(sample_state("scope-a")), t0 + 10_000)
            .unwrap();
        assert_eq!(restarted.current_surface(), BotDockSurface::Snoozed);
        assert_eq!(restarted.check_snooze_wake(until - 1).unwrap(), None);
        assert_eq!(
            restarted.check_snooze_wake(until + 1).unwrap(),
            Some((BotDockSurface::Snoozed, BotDockSurface::Compact))
        );

        // Zero-JSON raw pasted file ingestion + magic-byte MIME verification
        let pasted = restarted
            .accept_inline_raw_file(
                "shot.png",
                vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2],
            )
            .unwrap();
        assert_eq!(pasted.mime_type, "image/png");

        let deliver = restarted
            .prepare_send(
                BotDockSendRequest {
                    bot_id: "bot-atlas".to_string(),
                    mode: BotDockSendMode::Outcome,
                    content: "Deliver Q4 packet".to_string(),
                    dropped_ids: vec![pasted.id],
                    bot_specified: false,
                },
                &durable,
            )
            .unwrap();
        assert_eq!(deliver.staged_attachments[0].mime_type, "image/png");
        let sid = deliver.staged_attachments[0].staging_id.clone();
        assert!(durable.read_staged("scope-a", &sid).is_ok());

        restarted
            .handle_delivery_reply(
                &BotDockDeliveryReply {
                    delivery_id: deliver.delivery_id,
                    account_epoch: deliver.account_epoch,
                    ok: false,
                    error: Some("rejected".to_string()),
                },
                &durable,
            )
            .unwrap();
        assert!(durable.read_staged("scope-a", &sid).is_err());

        let outcome = restarted.publish_state(None, until + 10).unwrap();
        assert!(outcome.scope_changed);
        assert_eq!(outcome.surface, BotDockSurface::Off);
    }

    #[test]
    fn enforces_raw_paste_limits_utf8_header_decoding_and_drag_state_guard() {
        let dir = tempdir().unwrap();
        let ctrl = BotDockController::new(dir.path().join("botdock-settings.json"));
        let t0 = 1_766_400_000_000i64;

        // Drag state guard toggles accurately
        assert!(!ctrl.is_dragging());
        let _flag = ctrl.start_drag_session();
        assert!(ctrl.is_dragging());
        ctrl.stop_drag_session();
        assert!(!ctrl.is_dragging());

        // UTF-8 percent-encoded x-file-name header decoding
        assert_eq!(
            decode_percent_utf8("%E6%8A%A5%E5%91%8A.png").unwrap(),
            "报告.png"
        );
        assert!(decode_percent_utf8("%FF%FE").is_err());

        // Raw paste rejects >10 files cleanly
        ctrl.publish_state(Some(sample_state("scope-a")), t0)
            .unwrap();
        for idx in 0..MAX_BOTDOCK_DROP_FILES {
            ctrl.accept_inline_raw_file(&format!("file-{idx}.txt"), b"ok".to_vec())
                .unwrap();
        }
        assert!(
            ctrl.accept_inline_raw_file("overflow.txt", b"too-many".to_vec())
                .is_err()
        );
    }

    #[test]
    fn places_composer_aligned_to_capsule_quadrant_and_caches_measured_dimensions() {
        let primary = DisplayRect {
            x: 0,
            y: 0,
            width: 1000,
            height: 800,
        };

        // Bottom-right capsule -> composer above, right-aligned, shadow overlap = 21
        let bottom_right = compute_anchored_bounds(
            Some(SavedDockPosition {
                x: 860,
                y: 700,
                width: 96,
            }),
            96,
            96,
            &[primary],
            primary,
        );
        assert_eq!(
            bottom_right.composer_anchor_flags(),
            DockComposerAnchor {
                right: true,
                bottom: true
            }
        );
        let placed_br = place_dock_composer(&bottom_right, 356, 164, &[primary], primary);
        assert_eq!(placed_br.x, bottom_right.x + bottom_right.width - 356);
        assert_eq!(placed_br.y, bottom_right.y - 164 + 21);

        // Top-left capsule -> composer below, left-aligned, shadow overlap = 21
        let top_left = compute_anchored_bounds(
            Some(SavedDockPosition {
                x: 40,
                y: 40,
                width: 96,
            }),
            96,
            96,
            &[primary],
            primary,
        );
        assert_eq!(
            top_left.composer_anchor_flags(),
            DockComposerAnchor {
                right: false,
                bottom: false
            }
        );
        let placed_tl = place_dock_composer(&top_left, 356, 164, &[primary], primary);
        assert_eq!(placed_tl.x, top_left.x);
        assert_eq!(placed_tl.y, top_left.y + top_left.height - 21);

        // Controller caches real composer size and anchor state
        let dir = tempdir().unwrap();
        let ctrl = BotDockController::new(dir.path().join("botdock-settings.json"));
        ctrl.set_composer_dimensions(364, 172);
        assert_eq!(ctrl.composer_dimensions(), (364, 172));
        ctrl.set_composer_anchor(Some(DockComposerAnchor {
            right: false,
            bottom: true,
        }));
        let snap = ctrl.snapshot().unwrap();
        assert_eq!(
            snap.composer_anchor,
            Some(DockComposerAnchor {
                right: false,
                bottom: true
            })
        );
    }
}
