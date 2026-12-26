pub mod capture;
pub mod macos_tap;
pub mod shortcut;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Position, Size, State, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use uuid::Uuid;

use crate::durable_send::DurableSendStore;
use crate::error::{DesktopError, DesktopResult};
use crate::shortcuts::{ShortcutPlatform, ShortcutsStore};
use crate::window::{
    DisplayRect, MAIN_WINDOW_LABEL, SCREENBOT_WINDOW_LABEL, configure_overlay_panel_window,
    ensure_main_window, ensure_window_in, focus_main_window, resolve_cursor_monitor,
};

use self::capture::{
    CapturedFrame, EncodedDeliveryImage, capture_monitor, encode_delivery_image,
    encode_preview_jpeg, has_screen_recording_permission, open_screen_recording_settings,
};
use self::macos_tap::{
    has_input_monitoring_permission, request_input_monitoring_permission, resolve_listener_mode,
};
use self::shortcut::{
    ScreenBotShortcut, ScreenBotShortcutConfig, ScreenBotShortcutStatus, load_shortcut_config,
    save_shortcut_config, validate_screenbot_shortcut,
};

pub const DEBOUNCE_WINDOW_MS: u64 = 300;
pub const ENTRANCE_GUARD_MS: u64 = 1_650;
pub const RECAPTURE_HIDE_DELAY_MS: u64 = 80;
pub const IDLE_DESTROY_TIMEOUT_SECS: u64 = 120;
pub const MAX_DRAFT_CHARS: usize = 100_000;
pub const MAX_DICTATION_AUDIO_BYTES: usize = 25 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScreenBotPhase {
    Idle,
    Capturing,
    AwaitingReveal,
    Visible,
    Sending,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractiveRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBotRosterBot {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub is_primary: bool,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub avatar_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBotRoster {
    pub account_scope: String,
    pub locale: String,
    pub appearance: String,
    pub bots: Vec<ScreenBotRosterBot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBotShotPayload {
    pub shot_id: String,
    pub account_epoch: u64,
    pub preview_data_url: String,
    /// Logical display width in OS points
    pub width: i32,
    /// Logical display height in OS points
    pub height: i32,
    pub offset_x: i32,
    pub offset_y: i32,
    pub work_area: DisplayRect,
    pub draft: String,
    pub selected_bot_id: Option<String>,
    pub locale: String,
    pub appearance: String,
    pub bots: Vec<ScreenBotRosterBot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBotSendRequest {
    pub shot_id: String,
    pub bot_id: String,
    pub content: String,
    #[serde(default)]
    pub edited_image_base64: Option<String>,
    #[serde(default)]
    pub edited_mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBotDeliverEvent {
    pub shot_id: String,
    pub account_epoch: u64,
    pub nonce: String,
    pub bot_id: String,
    pub content: String,
    pub staging_id: String,
    pub file_name: String,
    pub mime_type: String,
    pub byte_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBotDeliveryReply {
    pub shot_id: String,
    pub account_epoch: u64,
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBotTranscribeRequest {
    pub shot_id: String,
    pub request_id: String,
    pub mime_type: String,
    pub audio_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBotTranscribeForwardEvent {
    pub shot_id: String,
    pub request_id: String,
    pub account_epoch: u64,
    pub mime_type: String,
    pub audio_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenBotTranscriptionReply {
    pub shot_id: String,
    pub request_id: String,
    pub account_epoch: u64,
    pub ok: bool,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

type EncodeSlot = Arc<(Mutex<Option<DesktopResult<EncodedDeliveryImage>>>, Condvar)>;

struct ActiveShot {
    shot_id: String,
    account_scope: String,
    account_epoch: u64,
    payload: ScreenBotShotPayload,
    cancel_encode: Arc<AtomicBool>,
    encoded: EncodeSlot,
    staged_id: Option<String>,
}

struct ScreenBotInner {
    phase: ScreenBotPhase,
    account_epoch: u64,
    roster: Option<ScreenBotRoster>,
    active_shot: Option<ActiveShot>,
    draft: String,
    selected_bot_id: Option<String>,
    dictation_in_flight: Option<String>,
    last_trigger_at: Option<Instant>,
    revealed_at: Option<Instant>,
    hidden_since: Option<Instant>,
    shortcut_config: ScreenBotShortcutConfig,
    interactive_rect: Option<InteractiveRect>,
    last_display_offset: (i32, i32),
    hit_test_running: bool,
}

#[derive(Debug)]
pub struct PublishRosterOutcome {
    pub scope_changed: bool,
    pub account_epoch: u64,
    pub orphan_staged: Option<(String, String)>,
}

pub struct ScreenBotController {
    config_path: PathBuf,
    inner: Mutex<ScreenBotInner>,
}

impl ScreenBotController {
    pub fn from_app(app: &AppHandle) -> Self {
        let base = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("botseat-desktop"));
        Self::new(base.join("screenbot-shortcut.json"))
    }

    pub fn new(config_path: PathBuf) -> Self {
        let shortcut_config = load_shortcut_config(&config_path);
        Self {
            config_path,
            inner: Mutex::new(ScreenBotInner {
                phase: ScreenBotPhase::Idle,
                account_epoch: 1,
                roster: None,
                active_shot: None,
                draft: String::new(),
                selected_bot_id: None,
                dictation_in_flight: None,
                last_trigger_at: None,
                revealed_at: None,
                hidden_since: None,
                shortcut_config,
                interactive_rect: None,
                last_display_offset: (0, 0),
                hit_test_running: false,
            }),
        }
    }

    pub fn current_shortcut_config(&self) -> ScreenBotShortcutConfig {
        self.inner
            .lock()
            .map(|g| g.shortcut_config.clone())
            .unwrap_or_default()
    }

    /// Publishes the active account roster from `main`.
    /// Any change in `accountScope` or sign-out (`None`) immediately increments `accountEpoch`,
    /// cancels in-flight encoding/sending/dictation, and returns any orphaned `(scope, stagingId)` to delete.
    pub fn publish_roster(
        &self,
        roster: Option<ScreenBotRoster>,
    ) -> DesktopResult<PublishRosterOutcome> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;

        let prev_scope = guard.roster.as_ref().map(|r| r.account_scope.as_str());
        let next_scope = roster.as_ref().map(|r| r.account_scope.as_str());
        let scope_changed = prev_scope != next_scope || roster.is_none();

        let mut orphan_to_discard: Option<(String, String)> = None;
        if scope_changed {
            guard.account_epoch += 1;
            if let Some(shot) = guard.active_shot.take() {
                shot.cancel_encode.store(true, Ordering::Relaxed);
                let (_, cvar) = &*shot.encoded;
                cvar.notify_all();
                if let Some(sid) = shot.staged_id {
                    orphan_to_discard = Some((shot.account_scope, sid));
                }
            }
            guard.phase = ScreenBotPhase::Idle;
            guard.draft.clear();
            guard.selected_bot_id = None;
            guard.dictation_in_flight = None;
            guard.revealed_at = None;
            guard.interactive_rect = None;
            guard.hidden_since = Some(Instant::now());
        }

        if let Some(ref next) = roster {
            if guard.selected_bot_id.is_none() {
                guard.selected_bot_id = next
                    .bots
                    .iter()
                    .find(|b| b.is_primary)
                    .or_else(|| next.bots.first())
                    .map(|b| b.id.clone());
            }
        }
        guard.roster = roster;
        Ok(PublishRosterOutcome {
            scope_changed,
            account_epoch: guard.account_epoch,
            orphan_staged: orphan_to_discard,
        })
    }

    pub fn shortcut_status(&self) -> DesktopResult<ScreenBotShortcutStatus> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
        let is_chord = matches!(
            guard.shortcut_config.shortcut,
            ScreenBotShortcut::Chord { .. }
        );
        let mode = Some(resolve_listener_mode(is_chord));
        let input_granted = has_input_monitoring_permission();
        Ok(ScreenBotShortcutStatus {
            display_label: guard.shortcut_config.shortcut.canonical_label(),
            shortcut: guard.shortcut_config.shortcut.clone(),
            watch_fn: guard.shortcut_config.watch_fn,
            mode,
            fn_watching: guard.shortcut_config.watch_fn && cfg!(target_os = "macos"),
            input_monitoring_granted: input_granted,
            screen_recording_granted: has_screen_recording_permission(),
        })
    }

    pub fn set_shortcut(
        &self,
        shortcut: ScreenBotShortcut,
        watch_fn: bool,
        in_app_bindings: &BTreeMap<String, String>,
        platform: ShortcutPlatform,
    ) -> DesktopResult<ScreenBotShortcutStatus> {
        let validated = validate_screenbot_shortcut(&shortcut, in_app_bindings, platform)?;
        let cfg = ScreenBotShortcutConfig {
            shortcut: validated,
            watch_fn: watch_fn && matches!(platform, ShortcutPlatform::MacOs),
        };
        save_shortcut_config(&self.config_path, &cfg)?;
        {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
            guard.shortcut_config = cfg;
        }
        self.shortcut_status()
    }

    /// Evaluates 300ms debounce, 1650ms entrance guard, and authenticated non-empty roster BEFORE
    /// invoking expensive OS screen capture.
    pub fn precheck_trigger(&self, now: Instant) -> DesktopResult<Option<bool>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;

        if let Some(last) = guard.last_trigger_at {
            if now.duration_since(last) < Duration::from_millis(DEBOUNCE_WINDOW_MS) {
                return Ok(None);
            }
        }
        if matches!(
            guard.phase,
            ScreenBotPhase::AwaitingReveal | ScreenBotPhase::Visible
        ) {
            if let Some(revealed) = guard.revealed_at {
                if now.duration_since(revealed) < Duration::from_millis(ENTRANCE_GUARD_MS) {
                    return Ok(None);
                }
            }
        }
        let Some(ref roster) = guard.roster else {
            return Err(DesktopError::new(
                "NOT_AUTHENTICATED",
                "Sign in to BotSeat before using ScreenBot",
            ));
        };
        if roster.bots.is_empty() {
            return Err(DesktopError::new(
                "NO_BOTS_AVAILABLE",
                "Create at least one Bot before using ScreenBot",
            ));
        }
        let is_recapture = matches!(
            guard.phase,
            ScreenBotPhase::Visible | ScreenBotPhase::AwaitingReveal
        );
        Ok(Some(is_recapture))
    }

    /// Commits a captured frame, kicks off off-thread lossless PNG (or >24 MiB JPEG 92%) encoding
    /// with `Condvar` completion signaling, and preserves draft on recapture.
    pub fn begin_capture_at(
        &self,
        now: Instant,
        frame: CapturedFrame,
    ) -> DesktopResult<Option<ScreenBotShotPayload>> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;

        if let Some(last) = guard.last_trigger_at {
            if now.duration_since(last) < Duration::from_millis(DEBOUNCE_WINDOW_MS) {
                return Ok(None);
            }
        }
        if matches!(
            guard.phase,
            ScreenBotPhase::AwaitingReveal | ScreenBotPhase::Visible
        ) {
            if let Some(revealed) = guard.revealed_at {
                if now.duration_since(revealed) < Duration::from_millis(ENTRANCE_GUARD_MS) {
                    return Ok(None);
                }
            }
        }

        let Some(roster) = guard.roster.clone() else {
            return Err(DesktopError::new(
                "NOT_AUTHENTICATED",
                "Sign in to BotSeat before using ScreenBot",
            ));
        };
        if roster.bots.is_empty() {
            return Err(DesktopError::new(
                "NO_BOTS_AVAILABLE",
                "Create at least one Bot before using ScreenBot",
            ));
        }

        let is_recapture = matches!(
            guard.phase,
            ScreenBotPhase::Visible | ScreenBotPhase::AwaitingReveal
        );
        if let Some(prev) = guard.active_shot.take() {
            prev.cancel_encode.store(true, Ordering::Relaxed);
            let (_, cvar) = &*prev.encoded;
            cvar.notify_all();
        }
        if !is_recapture {
            guard.draft.clear();
        }

        let preview_bytes = match frame.preview_jpeg.as_ref() {
            Some(preencoded) => preencoded.clone(),
            None => encode_preview_jpeg(&frame)?,
        };
        let preview_data_url = format!(
            "data:image/jpeg;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&preview_bytes)
        );

        let shot_id = Uuid::new_v4().to_string();
        let cancel_encode = Arc::new(AtomicBool::new(false));
        let encoded_slot: EncodeSlot = match frame.preencoded_delivery {
            Some(ready) => Arc::new((Mutex::new(Some(Ok(ready))), Condvar::new())),
            None => {
                let slot: EncodeSlot = Arc::new((Mutex::new(None), Condvar::new()));
                let frame_for_bg = frame.clone();
                let cancel_bg = Arc::clone(&cancel_encode);
                let slot_bg = Arc::clone(&slot);
                std::thread::spawn(move || {
                    let res = encode_delivery_image(&frame_for_bg, &cancel_bg);
                    let (lock, cvar) = &*slot_bg;
                    if let Ok(mut s) = lock.lock() {
                        *s = Some(res);
                    }
                    cvar.notify_all();
                });
                slot
            }
        };

        let selected_bot_id = guard.selected_bot_id.clone().or_else(|| {
            roster
                .bots
                .iter()
                .find(|b| b.is_primary)
                .or_else(|| roster.bots.first())
                .map(|b| b.id.clone())
        });
        guard.selected_bot_id = selected_bot_id.clone();

        let payload = ScreenBotShotPayload {
            shot_id: shot_id.clone(),
            account_epoch: guard.account_epoch,
            preview_data_url,
            width: frame.logical_width,
            height: frame.logical_height,
            offset_x: frame.offset_x,
            offset_y: frame.offset_y,
            work_area: frame.work_area,
            draft: guard.draft.clone(),
            selected_bot_id,
            locale: roster.locale,
            appearance: roster.appearance,
            bots: roster.bots,
        };

        guard.active_shot = Some(ActiveShot {
            shot_id,
            account_scope: roster.account_scope,
            account_epoch: guard.account_epoch,
            payload: payload.clone(),
            cancel_encode,
            encoded: encoded_slot,
            staged_id: None,
        });
        guard.last_display_offset = (frame.offset_x, frame.offset_y);
        guard.last_trigger_at = Some(now);
        guard.phase = ScreenBotPhase::AwaitingReveal;
        guard.hidden_since = None;

        Ok(Some(payload))
    }

    /// Cold-start pull endpoint: returns the currently pending/visible shot payload so a freshly
    /// created `screenbot` webview never misses the initial `screenbot:shot` event.
    pub fn active_shot_payload(&self) -> DesktopResult<Option<ScreenBotShotPayload>> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
        Ok(guard.active_shot.as_ref().map(|s| {
            let mut payload = s.payload.clone();
            payload.draft = guard.draft.clone();
            payload.selected_bot_id = guard.selected_bot_id.clone();
            payload
        }))
    }

    pub fn set_interactive_rect(&self, rect: Option<InteractiveRect>) -> DesktopResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
        guard.interactive_rect = rect;
        Ok(())
    }

    /// Tests whether a desktop cursor point (logical OS coordinates) lies inside the floating
    /// capsule's interactive hit region (including the post-send confirmation pill while visible).
    pub fn hit_test_point(&self, cursor_logical_x: f64, cursor_logical_y: f64) -> Option<bool> {
        let guard = self.inner.lock().ok()?;
        let (offset_x, offset_y) = if matches!(
            guard.phase,
            ScreenBotPhase::Visible | ScreenBotPhase::Sending | ScreenBotPhase::AwaitingReveal
        ) {
            let active = guard.active_shot.as_ref()?;
            (active.payload.offset_x, active.payload.offset_y)
        } else if guard.interactive_rect.is_some() {
            // Post-send confirmation pill remains clickable while the rest of the screen passes through.
            guard.last_display_offset
        } else {
            return None;
        };
        let Some(rect) = guard.interactive_rect else {
            // Until frontend reports its capsule bounding box, keep window interactive so clicks work
            return Some(true);
        };
        let local_x = cursor_logical_x - offset_x as f64;
        let local_y = cursor_logical_y - offset_y as f64;
        let inside = rect.width > 0.0
            && rect.height > 0.0
            && local_x >= rect.x
            && local_x <= rect.x + rect.width
            && local_y >= rect.y
            && local_y <= rect.y + rect.height;
        Some(inside)
    }

    pub fn try_claim_hit_test_loop(&self) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        if guard.hit_test_running {
            return false;
        }
        guard.hit_test_running = true;
        true
    }

    pub fn release_hit_test_loop(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.hit_test_running = false;
        }
    }

    pub fn mark_ready(&self, shot_id: &str, now: Instant) -> DesktopResult<()> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
        let active = guard
            .active_shot
            .as_ref()
            .ok_or_else(|| DesktopError::new("SHOT_EXPIRED", "No active ScreenBot shot"))?;
        if active.shot_id != shot_id {
            return Err(DesktopError::new(
                "SHOT_EXPIRED",
                "Ready notification does not match active ScreenBot shot",
            ));
        }
        guard.phase = ScreenBotPhase::Visible;
        guard.revealed_at = Some(now);
        Ok(())
    }

    pub fn update_draft(
        &self,
        shot_id: &str,
        draft: String,
        selected_bot_id: Option<String>,
    ) -> DesktopResult<()> {
        if draft.chars().count() > MAX_DRAFT_CHARS {
            return Err(DesktopError::invalid_input(format!(
                "Draft exceeds {MAX_DRAFT_CHARS} character limit"
            )));
        }
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
        let active = guard
            .active_shot
            .as_ref()
            .ok_or_else(|| DesktopError::new("SHOT_EXPIRED", "No active ScreenBot shot"))?;
        if active.shot_id != shot_id {
            return Err(DesktopError::new("SHOT_EXPIRED", "Stale shot id"));
        }
        guard.draft = draft;
        if selected_bot_id.is_some() {
            guard.selected_bot_id = selected_bot_id;
        }
        Ok(())
    }

    pub fn close_shot(
        &self,
        shot_id: Option<&str>,
        now: Instant,
    ) -> DesktopResult<Option<(String, String)>> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
        if let (Some(req_id), Some(active)) = (shot_id, guard.active_shot.as_ref()) {
            if active.shot_id != req_id {
                return Ok(None);
            }
        }
        let mut orphan = None;
        if let Some(shot) = guard.active_shot.take() {
            shot.cancel_encode.store(true, Ordering::Relaxed);
            let (_, cvar) = &*shot.encoded;
            cvar.notify_all();
            if let Some(sid) = shot.staged_id {
                orphan = Some((shot.account_scope, sid));
            }
        }
        guard.phase = ScreenBotPhase::Idle;
        guard.draft.clear();
        guard.dictation_in_flight = None;
        guard.revealed_at = None;
        guard.interactive_rect = None;
        guard.hidden_since = Some(now);
        Ok(orphan)
    }

    pub fn should_destroy_idle_window(&self, now: Instant, timeout: Duration) -> bool {
        let Ok(guard) = self.inner.lock() else {
            return false;
        };
        guard.phase == ScreenBotPhase::Idle
            && guard
                .hidden_since
                .is_some_and(|since| now.duration_since(since) >= timeout)
    }

    pub fn begin_dictation(
        &self,
        req: ScreenBotTranscribeRequest,
    ) -> DesktopResult<ScreenBotTranscribeForwardEvent> {
        let decoded_len = (req.audio_base64.len() * 3) / 4;
        if decoded_len > MAX_DICTATION_AUDIO_BYTES {
            return Err(DesktopError::invalid_input(
                "Dictation audio exceeds 25 MiB limit",
            ));
        }
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
        if guard.dictation_in_flight.is_some() {
            return Err(DesktopError::new(
                "DICTATION_BUSY",
                "Another ScreenBot dictation request is already in progress",
            ));
        }
        let active = guard
            .active_shot
            .as_ref()
            .ok_or_else(|| DesktopError::new("SHOT_EXPIRED", "No active ScreenBot shot"))?;
        if active.shot_id != req.shot_id {
            return Err(DesktopError::new("SHOT_EXPIRED", "Stale shot id"));
        }
        let epoch = active.account_epoch;
        guard.dictation_in_flight = Some(req.request_id.clone());
        Ok(ScreenBotTranscribeForwardEvent {
            shot_id: req.shot_id,
            request_id: req.request_id,
            account_epoch: epoch,
            mime_type: req.mime_type,
            audio_base64: req.audio_base64,
        })
    }

    pub fn finish_dictation(&self, reply: &ScreenBotTranscriptionReply) -> DesktopResult<bool> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
        if guard.dictation_in_flight.as_deref() == Some(reply.request_id.as_str()) {
            guard.dictation_in_flight = None;
        }
        Ok(guard.account_epoch == reply.account_epoch
            && guard
                .active_shot
                .as_ref()
                .is_some_and(|s| s.shot_id == reply.shot_id))
    }

    fn rollback_sending_if_active(&self, shot_id: &str, epoch: u64) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.phase == ScreenBotPhase::Sending
                && guard.account_epoch == epoch
                && guard
                    .active_shot
                    .as_ref()
                    .is_some_and(|s| s.shot_id == shot_id)
            {
                guard.phase = ScreenBotPhase::Visible;
            }
        }
    }

    /// Validates `shotId`, `botId`, awaits the in-flight background PNG/JPEG encode via `Condvar`
    /// (zero duplicate encode), writes to `DurableSendStore` Staging, and ALWAYS restores `Visible`
    /// if any step fails so the overlay never locks in `Sending` state.
    pub fn prepare_send(
        &self,
        req: ScreenBotSendRequest,
        durable_store: &DurableSendStore,
    ) -> DesktopResult<ScreenBotDeliverEvent> {
        if req.content.chars().count() > MAX_DRAFT_CHARS {
            return Err(DesktopError::invalid_input(format!(
                "Message exceeds {MAX_DRAFT_CHARS} character limit"
            )));
        }

        let (scope, epoch, cancel_flag, encoded_slot) = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
            if guard.phase == ScreenBotPhase::Sending {
                return Err(DesktopError::new(
                    "SEND_IN_PROGRESS",
                    "ScreenBot is already sending this screenshot",
                ));
            }
            let roster = guard
                .roster
                .as_ref()
                .ok_or_else(|| DesktopError::new("NOT_AUTHENTICATED", "Not signed in"))?;
            if !roster.bots.iter().any(|b| b.id == req.bot_id) {
                return Err(DesktopError::invalid_input(
                    "Target Bot is not in active roster",
                ));
            }
            let active = guard
                .active_shot
                .as_ref()
                .ok_or_else(|| DesktopError::new("SHOT_EXPIRED", "No active ScreenBot shot"))?;
            if active.shot_id != req.shot_id {
                return Err(DesktopError::new("SHOT_EXPIRED", "Stale shot id"));
            }
            let out = (
                active.account_scope.clone(),
                active.account_epoch,
                Arc::clone(&active.cancel_encode),
                Arc::clone(&active.encoded),
            );
            guard.phase = ScreenBotPhase::Sending;
            out
        };

        let result: DesktopResult<ScreenBotDeliverEvent> = (|| {
            let encoded = if let Some(raw_b64) = req.edited_image_base64.as_deref() {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(raw_b64.trim())
                    .map_err(|e| {
                        DesktopError::invalid_input(format!(
                            "Invalid base64 in edited ScreenBot image: {e}"
                        ))
                    })?;
                if bytes.is_empty() {
                    return Err(DesktopError::invalid_input(
                        "Edited ScreenBot image payload is empty",
                    ));
                }
                const MAX_EDITED_IMAGE_BYTES: usize = 25 * 1024 * 1024;
                if bytes.len() > MAX_EDITED_IMAGE_BYTES {
                    return Err(DesktopError::invalid_input(format!(
                        "Edited ScreenBot image exceeds {} MiB limit",
                        MAX_EDITED_IMAGE_BYTES / (1024 * 1024)
                    )));
                }
                let (mime_type, extension) = match req.edited_mime_type.as_deref() {
                    Some("image/jpeg") | Some("image/jpg") => ("image/jpeg", "jpg"),
                    _ => ("image/png", "png"),
                };
                capture::EncodedDeliveryImage {
                    bytes,
                    mime_type,
                    extension,
                    downgraded_to_jpeg: false,
                }
            } else {
                // Wait for background PNG/JPEG encode task instead of duplicating work
                let (lock, cvar) = &*encoded_slot;
                let mut slot = lock
                    .lock()
                    .map_err(|_| DesktopError::internal("ScreenBot encode mutex poisoned"))?;
                while slot.is_none() && !cancel_flag.load(Ordering::Relaxed) {
                    slot = cvar
                        .wait(slot)
                        .map_err(|_| DesktopError::internal("ScreenBot encode wait failed"))?;
                }
                if cancel_flag.load(Ordering::Relaxed) {
                    return Err(DesktopError::new(
                        "SHOT_EXPIRED",
                        "ScreenBot encode was cancelled",
                    ));
                }
                slot.clone()
                    .ok_or_else(|| DesktopError::internal("Missing encoded ScreenBot frame"))??
            };

            let staging_id = Uuid::new_v4().to_string();
            let meta = durable_store.stage_file(&scope, &staging_id, &encoded.bytes)?;

            let mut guard = self
                .inner
                .lock()
                .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
            if guard.account_epoch != epoch
                || guard
                    .active_shot
                    .as_ref()
                    .is_none_or(|s| s.shot_id != req.shot_id)
            {
                drop(guard);
                let _ = durable_store.discard_staged(&scope, &staging_id);
                return Err(DesktopError::new(
                    "SHOT_EXPIRED",
                    "Account changed while preparing ScreenBot delivery",
                ));
            }

            if let Some(shot) = guard.active_shot.as_mut() {
                shot.staged_id = Some(staging_id.clone());
            }

            Ok(ScreenBotDeliverEvent {
                nonce: format!("screenbot-{}", req.shot_id),
                shot_id: req.shot_id.clone(),
                account_epoch: epoch,
                bot_id: req.bot_id,
                content: req.content,
                staging_id: meta.staging_id,
                file_name: format!("screenbot-capture.{}", encoded.extension),
                mime_type: encoded.mime_type.to_string(),
                byte_size: meta.byte_size,
            })
        })();

        if result.is_err() {
            self.rollback_sending_if_active(&req.shot_id, epoch);
        }
        result
    }

    pub fn handle_delivery_reply(
        &self,
        reply: &ScreenBotDeliveryReply,
        durable_store: &DurableSendStore,
    ) -> DesktopResult<bool> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| DesktopError::internal("ScreenBot mutex poisoned"))?;
        if guard.account_epoch != reply.account_epoch {
            return Ok(false);
        }
        if reply.ok {
            guard.active_shot = None;
            guard.draft.clear();
            guard.phase = ScreenBotPhase::Idle;
            guard.interactive_rect = None;
            guard.hidden_since = Some(Instant::now());
            return Ok(true);
        }

        if let Some(shot) = guard.active_shot.as_mut() {
            if let Some(sid) = shot.staged_id.take() {
                let _ = durable_store.discard_staged(&shot.account_scope, &sid);
            }
        }
        guard.phase = ScreenBotPhase::Visible;
        Ok(true)
    }

    pub fn current_phase(&self) -> ScreenBotPhase {
        self.inner
            .lock()
            .map(|g| g.phase)
            .unwrap_or(ScreenBotPhase::Idle)
    }

    pub fn current_epoch(&self) -> u64 {
        self.inner.lock().map(|g| g.account_epoch).unwrap_or(0)
    }
}

/// Registers (or unregisters) standard OS global accelerators via `tauri-plugin-global-shortcut`
/// (e.g. `Ctrl+Shift+2` on Windows/Linux or custom accelerator on macOS).
pub fn sync_global_shortcut(app: &AppHandle) {
    let Some(controller) = app.try_state::<ScreenBotController>() else {
        return;
    };
    let cfg = controller.current_shortcut_config();
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();

    if let ScreenBotShortcut::Accelerator { accelerator } = cfg.shortcut {
        let app_clone = app.clone();
        if let Err(err) = gs.on_shortcut(accelerator.as_str(), move |_app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                let handle = app_clone.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = trigger_capture_internal(&handle).await;
                });
            }
        }) {
            tracing::warn!(
                accelerator = %accelerator,
                "Failed to register ScreenBot global shortcut: {err}"
            );
        } else {
            tracing::info!(accelerator = %accelerator, "Registered ScreenBot global shortcut");
        }
    }
}

/// Ensures the credential-free full-monitor non-activating `screenbot` overlay exists and covers
/// the exact target display. Intentionally does NOT apply full-window glass (only the capsule
/// renders glass, keeping desktop preview crisp).
fn ensure_screenbot_window(
    app: &AppHandle,
    payload: &ScreenBotShotPayload,
) -> DesktopResult<WebviewWindow> {
    let win = if let Some(existing) = app.get_webview_window(SCREENBOT_WINDOW_LABEL) {
        existing
    } else {
        let built = WebviewWindowBuilder::new(
            app,
            SCREENBOT_WINDOW_LABEL,
            WebviewUrl::App("screenbot.html".into()),
        )
        .title("ScreenBot")
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .resizable(false)
        .focused(false)
        .accept_first_mouse(true)
        .build()
        .map_err(|e| DesktopError::internal(format!("Failed to create ScreenBot window: {e}")))?;
        configure_overlay_panel_window(&built, true);
        built
    };

    let _ = win.set_position(Position::Logical(LogicalPosition::new(
        payload.offset_x as f64,
        payload.offset_y as f64,
    )));
    let _ = win.set_size(Size::Logical(LogicalSize::new(
        payload.width as f64,
        payload.height as f64,
    )));
    Ok(win)
}

/// Spawns a lightweight 20ms host cursor hit-test loop ONLY while `ScreenBot` is visible so
/// click-through stays enabled outside the floating capsule AND hovering back onto the capsule
/// immediately re-enables mouse interaction (fixing Tauri's lack of Electron `forward: true`).
fn start_hit_test_loop_if_needed(app: AppHandle) {
    let Some(controller) = app.try_state::<ScreenBotController>() else {
        return;
    };
    if !controller.try_claim_hit_test_loop() {
        return;
    }

    tauri::async_runtime::spawn(async move {
        let mut last_ignore: Option<bool> = None;
        loop {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let Some(ctrl) = app.try_state::<ScreenBotController>() else {
                break;
            };
            let Some(win) = app.get_webview_window(SCREENBOT_WINDOW_LABEL) else {
                ctrl.release_hit_test_loop();
                break;
            };
            let scale = win.scale_factor().unwrap_or(1.0).max(0.5);
            let cursor = match app.cursor_position() {
                Ok(pos) => pos,
                Err(_) => continue,
            };
            let Some(inside) = ctrl.hit_test_point(cursor.x / scale, cursor.y / scale) else {
                let _ = win.set_ignore_cursor_events(false);
                ctrl.release_hit_test_loop();
                break;
            };
            let ignore = !inside;
            if last_ignore != Some(ignore) {
                let _ = win.set_ignore_cursor_events(ignore);
                last_ignore = Some(ignore);
            }
        }
    });
}

/// Ensures the hidden `screenbot` overlay WebView exists early so WebKit loads `screenbot.html`
/// in parallel with the OS screen capture on cold start (remains invisible during capture).
fn prewarm_hidden_screenbot_window(app: &AppHandle) {
    if app.get_webview_window(SCREENBOT_WINDOW_LABEL).is_some() {
        return;
    }
    if let Ok(built) = WebviewWindowBuilder::new(
        app,
        SCREENBOT_WINDOW_LABEL,
        WebviewUrl::App("screenbot.html".into()),
    )
    .title("ScreenBot")
    .decorations(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .visible(false)
    .resizable(false)
    .focused(false)
    .accept_first_mouse(true)
    .build()
    {
        configure_overlay_panel_window(&built, true);
    }
}

/// Host-internal async capture trigger used by macOS CGEventTap/poll, Windows/Linux global
/// shortcut, Settings test button, and overlay Recapture button. Never blocks the UI event loop.
pub async fn trigger_capture_internal(
    app: &AppHandle,
) -> DesktopResult<Option<ScreenBotShotPayload>> {
    let started_at = Instant::now();
    if !has_screen_recording_permission() {
        let _ = open_screen_recording_settings();
        return Err(DesktopError::new(
            "SCREEN_PERMISSION_DENIED",
            "macOS Screen Recording permission is required",
        ));
    }

    let is_recapture = {
        let ctrl = app
            .try_state::<ScreenBotController>()
            .ok_or_else(|| DesktopError::internal("ScreenBotController unavailable"))?;
        match ctrl.precheck_trigger(Instant::now()) {
            Ok(Some(recap)) => recap,
            Ok(None) => return Ok(None),
            Err(err) if err.code == "NOT_AUTHENTICATED" => {
                focus_main_window(app);
                return Err(err);
            }
            Err(err) => return Err(err),
        }
    };

    if is_recapture {
        if let Some(overlay) = app.get_webview_window(SCREENBOT_WINDOW_LABEL) {
            let _ = overlay.hide();
            tokio::time::sleep(Duration::from_millis(RECAPTURE_HIDE_DELAY_MS)).await;
        }
    } else {
        prewarm_hidden_screenbot_window(app);
    }

    let monitor = resolve_cursor_monitor(app)?;
    let frame = tokio::task::spawn_blocking(move || capture_monitor(monitor))
        .await
        .map_err(|e| DesktopError::internal(format!("Screen capture join failed: {e}")))??;
    let capture_ms = started_at.elapsed().as_millis();

    let maybe_payload = {
        let ctrl = app
            .try_state::<ScreenBotController>()
            .ok_or_else(|| DesktopError::internal("ScreenBotController unavailable"))?;
        ctrl.begin_capture_at(Instant::now(), frame)?
    };

    if let Some(ref payload) = maybe_payload {
        let overlay = ensure_screenbot_window(app, payload)?;
        let _ = overlay.emit("screenbot:shot", payload);
        start_hit_test_loop_if_needed(app.clone());
        tracing::info!(
            capture_ms,
            total_ms = started_at.elapsed().as_millis(),
            "ScreenBot capture dispatched to overlay"
        );
    }
    Ok(maybe_payload)
}

/// Called when `main` window reloads, closes, or destroys to immediately revoke ScreenBot state.
pub fn reset_screenbot_on_main_lifecycle(app: &AppHandle) {
    if let (Some(ctrl), Some(durable)) = (
        app.try_state::<ScreenBotController>(),
        app.try_state::<DurableSendStore>(),
    ) {
        if let Ok(outcome) = ctrl.publish_roster(None) {
            if let Some((scope, sid)) = outcome.orphan_staged {
                let _ = durable.discard_staged(&scope, &sid);
            }
            if let Some(overlay) = app.get_webview_window(SCREENBOT_WINDOW_LABEL) {
                let _ = overlay.emit(
                    "screenbot:reset",
                    serde_json::json!({ "accountEpoch": outcome.account_epoch }),
                );
                let _ = overlay.hide();
            }
        }
    }
}

#[tauri::command]
pub fn screenbot_publish_roster(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, ScreenBotController>,
    durable_store: State<'_, DurableSendStore>,
    roster: Option<ScreenBotRoster>,
) -> DesktopResult<u64> {
    ensure_main_window(&window, "screenbot_publish_roster")?;
    let outcome = controller.publish_roster(roster.clone())?;
    if let Some((scope, sid)) = outcome.orphan_staged {
        let _ = durable_store.discard_staged(&scope, &sid);
    }
    if outcome.scope_changed {
        if let Some(overlay) = app.get_webview_window(SCREENBOT_WINDOW_LABEL) {
            let _ = overlay.emit(
                "screenbot:reset",
                serde_json::json!({ "accountEpoch": outcome.account_epoch }),
            );
            let _ = overlay.hide();
        }
    } else if let (Some(overlay), Some(r)) =
        (app.get_webview_window(SCREENBOT_WINDOW_LABEL), roster)
    {
        let _ = overlay.emit("screenbot:roster", r);
    }
    Ok(outcome.account_epoch)
}

#[tauri::command]
pub async fn screenbot_trigger_capture(
    window: WebviewWindow,
    app: AppHandle,
) -> DesktopResult<Option<ScreenBotShotPayload>> {
    ensure_main_window(&window, "screenbot_trigger_capture")?;
    trigger_capture_internal(&app).await
}

#[tauri::command]
pub async fn screenbot_recapture(
    window: WebviewWindow,
    app: AppHandle,
) -> DesktopResult<Option<ScreenBotShotPayload>> {
    ensure_window_in(&window, &[SCREENBOT_WINDOW_LABEL], "screenbot_recapture")?;
    trigger_capture_internal(&app).await
}

#[tauri::command]
pub fn screenbot_get_shot(
    window: WebviewWindow,
    controller: State<'_, ScreenBotController>,
) -> DesktopResult<Option<ScreenBotShotPayload>> {
    ensure_window_in(&window, &[SCREENBOT_WINDOW_LABEL], "screenbot_get_shot")?;
    controller.active_shot_payload()
}

#[tauri::command]
pub fn screenbot_ready(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, ScreenBotController>,
    shot_id: String,
) -> DesktopResult<()> {
    ensure_window_in(&window, &[SCREENBOT_WINDOW_LABEL], "screenbot_ready")?;
    controller.mark_ready(&shot_id, Instant::now())?;
    let _ = window.show();
    start_hit_test_loop_if_needed(app);
    Ok(())
}

#[tauri::command]
pub fn screenbot_set_interactive(window: WebviewWindow, interactive: bool) -> DesktopResult<()> {
    ensure_window_in(
        &window,
        &[SCREENBOT_WINDOW_LABEL],
        "screenbot_set_interactive",
    )?;
    let _ = window.set_ignore_cursor_events(!interactive);
    Ok(())
}

#[tauri::command]
pub fn screenbot_set_interactive_rect(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, ScreenBotController>,
    rect: Option<InteractiveRect>,
) -> DesktopResult<()> {
    ensure_window_in(
        &window,
        &[SCREENBOT_WINDOW_LABEL],
        "screenbot_set_interactive_rect",
    )?;
    let should_track = rect.is_some();
    controller.set_interactive_rect(rect)?;
    if should_track {
        start_hit_test_loop_if_needed(app);
    }
    Ok(())
}

#[tauri::command]
pub fn screenbot_focus(window: WebviewWindow) -> DesktopResult<()> {
    ensure_window_in(&window, &[SCREENBOT_WINDOW_LABEL], "screenbot_focus")?;
    // Non-activating panel: dispatch makeKeyAndOrderFront on the macOS main thread
    #[cfg(target_os = "macos")]
    {
        let win_clone = window.clone();
        let _ = window.run_on_main_thread(move || {
            use objc2::msg_send;
            use objc2::runtime::AnyObject;
            if let Ok(raw) = win_clone.ns_window() {
                let ns_win = raw as *mut AnyObject;
                if !ns_win.is_null() {
                    unsafe {
                        let _: () =
                            msg_send![ns_win, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
                    }
                }
            }
        });
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window.set_focus();
        Ok(())
    }
}

#[tauri::command]
pub fn screenbot_update_draft(
    window: WebviewWindow,
    controller: State<'_, ScreenBotController>,
    shot_id: String,
    draft: String,
    selected_bot_id: Option<String>,
) -> DesktopResult<()> {
    ensure_window_in(&window, &[SCREENBOT_WINDOW_LABEL], "screenbot_update_draft")?;
    controller.update_draft(&shot_id, draft, selected_bot_id)
}

#[tauri::command]
pub fn screenbot_closed(
    window: WebviewWindow,
    controller: State<'_, ScreenBotController>,
    durable_store: State<'_, DurableSendStore>,
    shot_id: Option<String>,
) -> DesktopResult<()> {
    ensure_window_in(&window, &[SCREENBOT_WINDOW_LABEL], "screenbot_closed")?;
    if let Some((scope, sid)) = controller.close_shot(shot_id.as_deref(), Instant::now())? {
        let _ = durable_store.discard_staged(&scope, &sid);
    }
    let _ = window.hide();
    Ok(())
}

#[tauri::command]
pub fn screenbot_open_chat(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, ScreenBotController>,
    durable_store: State<'_, DurableSendStore>,
    bot_id: String,
) -> DesktopResult<()> {
    ensure_window_in(&window, &[SCREENBOT_WINDOW_LABEL], "screenbot_open_chat")?;
    if let Some((scope, sid)) = controller.close_shot(None, Instant::now())? {
        let _ = durable_store.discard_staged(&scope, &sid);
    }
    let _ = window.hide();
    focus_main_window(&app);
    if let Some(main_win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = main_win.emit(
            "screenbot:open-chat",
            serde_json::json!({ "botId": bot_id }),
        );
    }
    Ok(())
}

#[tauri::command]
pub fn screenbot_transcribe(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, ScreenBotController>,
    request: ScreenBotTranscribeRequest,
) -> DesktopResult<()> {
    ensure_window_in(&window, &[SCREENBOT_WINDOW_LABEL], "screenbot_transcribe")?;
    let forwarded = controller.begin_dictation(request)?;
    if let Some(main_win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = main_win.emit("screenbot:transcribe", forwarded);
    }
    Ok(())
}

#[tauri::command]
pub fn screenbot_reply_transcription(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, ScreenBotController>,
    reply: ScreenBotTranscriptionReply,
) -> DesktopResult<()> {
    ensure_main_window(&window, "screenbot_reply_transcription")?;
    if controller.finish_dictation(&reply)? {
        if let Some(overlay) = app.get_webview_window(SCREENBOT_WINDOW_LABEL) {
            let _ = overlay.emit("screenbot:transcription-result", reply);
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn screenbot_send(
    window: WebviewWindow,
    app: AppHandle,
    request: ScreenBotSendRequest,
) -> DesktopResult<ScreenBotDeliverEvent> {
    ensure_window_in(&window, &[SCREENBOT_WINDOW_LABEL], "screenbot_send")?;
    let app_for_task = app.clone();
    let deliver = tokio::task::spawn_blocking(move || {
        let ctrl = app_for_task
            .try_state::<ScreenBotController>()
            .ok_or_else(|| DesktopError::internal("ScreenBotController unavailable"))?;
        let durable = app_for_task
            .try_state::<DurableSendStore>()
            .ok_or_else(|| DesktopError::internal("DurableSendStore unavailable"))?;
        ctrl.prepare_send(request, &durable)
    })
    .await
    .map_err(|e| DesktopError::internal(format!("ScreenBot send worker failed: {e}")))??;

    if let Some(main_win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        let _ = main_win.emit("screenbot:deliver", &deliver);
    }
    Ok(deliver)
}

#[tauri::command]
pub fn screenbot_reply_delivery(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, ScreenBotController>,
    durable_store: State<'_, DurableSendStore>,
    reply: ScreenBotDeliveryReply,
) -> DesktopResult<()> {
    ensure_main_window(&window, "screenbot_reply_delivery")?;
    if controller.handle_delivery_reply(&reply, &durable_store)? {
        if let Some(overlay) = app.get_webview_window(SCREENBOT_WINDOW_LABEL) {
            let _ = overlay.emit("screenbot:delivery-result", &reply);
        }
    }
    Ok(())
}

#[tauri::command]
pub fn screenbot_shortcut_status(
    window: WebviewWindow,
    controller: State<'_, ScreenBotController>,
) -> DesktopResult<ScreenBotShortcutStatus> {
    ensure_main_window(&window, "screenbot_shortcut_status")?;
    controller.shortcut_status()
}

#[tauri::command]
pub fn screenbot_shortcut_set(
    window: WebviewWindow,
    app: AppHandle,
    controller: State<'_, ScreenBotController>,
    shortcuts_store: State<'_, ShortcutsStore>,
    shortcut: ScreenBotShortcut,
    watch_fn: bool,
) -> DesktopResult<ScreenBotShortcutStatus> {
    ensure_main_window(&window, "screenbot_shortcut_set")?;
    let in_app = shortcuts_store.get().bindings;
    let status =
        controller.set_shortcut(shortcut, watch_fn, &in_app, ShortcutPlatform::current())?;
    let _ = shortcuts_store.set_binding("screenbot", Some(status.display_label.clone()));
    sync_global_shortcut(&app);
    Ok(status)
}

#[tauri::command]
pub fn screenbot_request_input_monitoring(
    window: WebviewWindow,
    check: bool,
) -> DesktopResult<bool> {
    ensure_main_window(&window, "screenbot_request_input_monitoring")?;
    Ok(request_input_monitoring_permission(check))
}

#[cfg(test)]
mod tests {
    use self::capture::encode_delivery_image_with_limit;
    use self::macos_tap::{ChordEvent, ModifierChordDetector};
    use self::shortcut::ChordModifier;
    use super::*;
    use tempfile::tempdir;

    fn sample_frame(width: u32, height: u32) -> CapturedFrame {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        let mut seed: u32 = 0x1234_5678;
        for _ in 0..(width * height) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            rgba.push((seed >> 24) as u8);
            rgba.push((seed >> 16) as u8);
            rgba.push((seed >> 8) as u8);
            rgba.push(255);
        }
        CapturedFrame {
            pixel_width: width,
            pixel_height: height,
            logical_width: width as i32,
            logical_height: height as i32,
            offset_x: 100,
            offset_y: 50,
            work_area: DisplayRect {
                x: 100,
                y: 50,
                width: width as i32,
                height: height as i32,
            },
            scale_factor: 1.0,
            rgba,
            preview_jpeg: None,
            preencoded_delivery: None,
        }
    }

    fn sample_roster(scope: &str) -> ScreenBotRoster {
        ScreenBotRoster {
            account_scope: scope.to_string(),
            locale: "zh-CN".to_string(),
            appearance: "light".to_string(),
            bots: vec![ScreenBotRosterBot {
                id: "bot-atlas".to_string(),
                name: "Atlas".to_string(),
                title: Some("PM".to_string()),
                is_primary: true,
                icon: None,
                color: None,
                avatar_data_url: None,
            }],
        }
    }

    #[test]
    fn validates_screenbot_shortcuts_and_detects_double_modifier_chords_and_fn() {
        let mut in_app = BTreeMap::new();
        in_app.insert("globalSearch".to_string(), "CmdOrCtrl+K".to_string());

        assert!(
            validate_screenbot_shortcut(
                &ScreenBotShortcut::Chord {
                    modifier: ChordModifier::Command,
                },
                &in_app,
                ShortcutPlatform::MacOs
            )
            .is_ok()
        );

        assert!(
            validate_screenbot_shortcut(
                &ScreenBotShortcut::Chord {
                    modifier: ChordModifier::Command,
                },
                &in_app,
                ShortcutPlatform::Windows
            )
            .is_err()
        );
        assert!(
            validate_screenbot_shortcut(
                &ScreenBotShortcut::Accelerator {
                    accelerator: "Ctrl+Shift+2".to_string(),
                },
                &in_app,
                ShortcutPlatform::Windows
            )
            .is_ok()
        );

        assert!(
            validate_screenbot_shortcut(
                &ScreenBotShortcut::Accelerator {
                    accelerator: "CmdOrCtrl+K".to_string(),
                },
                &in_app,
                ShortcutPlatform::MacOs
            )
            .is_err()
        );

        let mut detector = ModifierChordDetector::default();
        assert_eq!(
            detector.on_modifier_change(
                ChordModifier::Command,
                ChordModifier::Command,
                false,
                true
            ),
            ChordEvent::None
        );
        assert_eq!(
            detector.on_modifier_change(ChordModifier::Command, ChordModifier::Command, true, true),
            ChordEvent::TriggerScreenBot
        );
        // Switching target from Command to Shift resets prior chord state immediately.
        let (l_shift_only_l, l_shift_only_r) = macos_tap::chord_state_from_flags(
            ChordModifier::Shift,
            macos_tap::K_CG_EVENT_FLAG_MASK_SHIFT | macos_tap::NX_DEVICELSHIFTKEYMASK,
        );
        assert_eq!((l_shift_only_l, l_shift_only_r), (true, false));
        assert_eq!(
            detector.on_chord_flags(ChordModifier::Shift, l_shift_only_l, l_shift_only_r),
            ChordEvent::None
        );
        let (both_shift_l, both_shift_r) = macos_tap::chord_state_from_flags(
            ChordModifier::Shift,
            macos_tap::K_CG_EVENT_FLAG_MASK_SHIFT
                | macos_tap::NX_DEVICELSHIFTKEYMASK
                | macos_tap::NX_DEVICERSHIFTKEYMASK,
        );
        assert_eq!((both_shift_l, both_shift_r), (true, true));
        assert_eq!(
            detector.on_chord_flags(ChordModifier::Shift, both_shift_l, both_shift_r),
            ChordEvent::TriggerScreenBot
        );
        // Releasing only one Shift must not re-fire; releasing both re-arms the chord.
        assert_eq!(
            detector.on_chord_flags(ChordModifier::Shift, true, false),
            ChordEvent::None
        );
        assert_eq!(
            detector.on_chord_flags(ChordModifier::Shift, true, true),
            ChordEvent::None
        );
        assert_eq!(
            detector.on_chord_flags(ChordModifier::Shift, false, false),
            ChordEvent::None
        );
        assert_eq!(
            detector.on_chord_flags(ChordModifier::Shift, true, true),
            ChordEvent::TriggerScreenBot
        );
        assert_eq!(detector.on_fn_change(true), ChordEvent::FnPressed);
        assert_eq!(detector.on_fn_change(false), ChordEvent::FnReleased);
    }

    #[test]
    fn enforces_debounce_entrance_guard_recapture_hit_testing_rollback_and_epoch_revocation() {
        let dir = tempdir().unwrap();
        let ctrl = ScreenBotController::new(dir.path().join("sb.json"));
        let durable = DurableSendStore::new(dir.path().to_path_buf());
        let t0 = Instant::now();

        assert!(ctrl.begin_capture_at(t0, sample_frame(64, 64)).is_err());

        ctrl.publish_roster(Some(sample_roster("scope-1"))).unwrap();
        let shot1 = ctrl
            .begin_capture_at(t0, sample_frame(64, 64))
            .unwrap()
            .expect("first shot must succeed");
        // Cold-start pull returns active shot before reveal
        assert_eq!(
            ctrl.active_shot_payload().unwrap().unwrap().shot_id,
            shot1.shot_id
        );

        ctrl.mark_ready(&shot1.shot_id, t0).unwrap();
        ctrl.update_draft(&shot1.shot_id, "Keep this draft!".to_string(), None)
            .unwrap();

        // Hit-testing switches click-through accurately relative to display offset (100, 50)
        ctrl.set_interactive_rect(Some(InteractiveRect {
            x: 10.0,
            y: 20.0,
            width: 40.0,
            height: 30.0,
        }))
        .unwrap();
        assert_eq!(ctrl.hit_test_point(120.0, 80.0), Some(true));
        assert_eq!(ctrl.hit_test_point(105.0, 55.0), Some(false));

        // Debounce & entrance guard
        assert!(
            ctrl.begin_capture_at(t0 + Duration::from_millis(120), sample_frame(64, 64))
                .unwrap()
                .is_none()
        );
        assert!(
            ctrl.begin_capture_at(t0 + Duration::from_millis(900), sample_frame(64, 64))
                .unwrap()
                .is_none()
        );

        // Recapture after 1,650ms preserves draft
        let shot2 = ctrl
            .begin_capture_at(t0 + Duration::from_millis(1_800), sample_frame(64, 64))
            .unwrap()
            .expect("recapture must succeed");
        assert_ne!(shot2.shot_id, shot1.shot_id);
        assert_eq!(shot2.draft, "Keep this draft!");
        ctrl.mark_ready(&shot2.shot_id, t0 + Duration::from_millis(1_820))
            .unwrap();

        // Invalid Bot fails without sticking phase in Sending
        assert!(
            ctrl.prepare_send(
                ScreenBotSendRequest {
                    shot_id: shot2.shot_id.clone(),
                    bot_id: "unknown-bot".to_string(),
                    content: "hi".to_string(),
                    edited_image_base64: None,
                    edited_mime_type: None,
                },
                &durable
            )
            .is_err()
        );
        assert_eq!(ctrl.current_phase(), ScreenBotPhase::Visible);

        // Valid send awaits background encode and stages cleanly
        let delivered = ctrl
            .prepare_send(
                ScreenBotSendRequest {
                    shot_id: shot2.shot_id.clone(),
                    bot_id: "bot-atlas".to_string(),
                    content: "Keep this draft!".to_string(),
                    edited_image_base64: None,
                    edited_mime_type: None,
                },
                &durable,
            )
            .unwrap();
        assert_eq!(delivered.nonce, format!("screenbot-{}", shot2.shot_id));
        assert!(
            durable
                .read_staged("scope-1", &delivered.staging_id)
                .is_ok()
        );

        // Account change revokes immediately & discards staged file
        let epoch_before = ctrl.current_epoch();
        let outcome = ctrl.publish_roster(Some(sample_roster("scope-2"))).unwrap();
        assert!(outcome.scope_changed);
        assert_eq!(outcome.account_epoch, epoch_before + 1);
        assert_eq!(ctrl.current_phase(), ScreenBotPhase::Idle);
        let (orphan_scope, orphan_id) = outcome
            .orphan_staged
            .expect("in-flight staged file must be returned");
        durable.discard_staged(&orphan_scope, &orphan_id).unwrap();
        assert!(durable.read_staged(&orphan_scope, &orphan_id).is_err());

        let later = Instant::now() + Duration::from_secs(IDLE_DESTROY_TIMEOUT_SECS + 1);
        assert!(
            ctrl.should_destroy_idle_window(later, Duration::from_secs(IDLE_DESTROY_TIMEOUT_SECS))
        );
    }

    #[test]
    fn falls_back_to_jpeg_92_when_png_exceeds_budget_and_honors_cancellation() {
        let frame = sample_frame(128, 128);
        let cancel = Arc::new(AtomicBool::new(false));

        let png = encode_delivery_image_with_limit(&frame, 10 * 1024 * 1024, &cancel).unwrap();
        assert_eq!(png.mime_type, "image/png");
        assert!(!png.downgraded_to_jpeg);

        let jpg = encode_delivery_image_with_limit(&frame, 1024, &cancel).unwrap();
        assert_eq!(jpg.mime_type, "image/jpeg");
        assert!(jpg.downgraded_to_jpeg);
        assert_eq!(&jpg.bytes[0..2], &[0xFF, 0xD8]);

        cancel.store(true, Ordering::Relaxed);
        assert!(encode_delivery_image_with_limit(&frame, 10 * 1024 * 1024, &cancel).is_err());
    }

    #[test]
    fn stages_edited_image_bytes_when_provided_in_send_request() {
        let dir = tempdir().unwrap();
        let ctrl = ScreenBotController::new(dir.path().join("sb.json"));
        let durable = DurableSendStore::new(dir.path().to_path_buf());
        let t0 = Instant::now();

        ctrl.publish_roster(Some(sample_roster("scope-edit")))
            .unwrap();
        let shot = ctrl
            .begin_capture_at(t0, sample_frame(32, 32))
            .unwrap()
            .expect("shot");
        ctrl.mark_ready(&shot.shot_id, t0).unwrap();

        let edited_bytes = b"\x89PNG\r\n\x1a\ncropped-and-annotated";
        let edited_b64 = base64::engine::general_purpose::STANDARD.encode(edited_bytes);
        let deliver = ctrl
            .prepare_send(
                ScreenBotSendRequest {
                    shot_id: shot.shot_id.clone(),
                    bot_id: "bot-atlas".to_string(),
                    content: "Look at the circled area".to_string(),
                    edited_image_base64: Some(edited_b64),
                    edited_mime_type: Some("image/png".to_string()),
                },
                &durable,
            )
            .unwrap();

        assert_eq!(deliver.mime_type, "image/png");
        assert_eq!(deliver.file_name, "screenbot-capture.png");
        assert_eq!(deliver.byte_size, edited_bytes.len() as u64);
        let staged = durable
            .read_staged("scope-edit", &deliver.staging_id)
            .unwrap();
        assert_eq!(staged, edited_bytes);
    }
}
