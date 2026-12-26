//! Cross-platform `ScreenController` state machine (`FP-090`):
//! - Serial FIFO execution queue (1 active call per machine, cancelled callers evicted immediately)
//! - Per-`botId` latest frame geometry & display topology validation (`screenshot_required` / `display_changed`)
//! - Drive vs Background accessibility execution (NEVER silently downgrades Background to Drive)
//! - 4-category high-risk confirmation guard with Fail-Closed countdown & voice confirmation events
//! - Privacy window black-out masking before JPEG encoding
//! - `Escx2` (< 1s) emergency stop (`user_stopped`), 24pt user takeover (`user_took_over`),
//!   switch-off (`screen_off`), suspend (`system_suspend`), disconnect (`machine_disconnected`) + `releaseAll`
//! - `Spec 009` live voice screen endpoints (`/v1/screen/{voice-session,sync-frame,ax-list}`)
//! - Whitelisted metadata-only logs (`HostScreenSafeLog`, zero screenshot bytes / typed text / titles).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use botseat_core::CoreError;
use botseat_core::host_bridge::{
    AxListItem, ESC_DOUBLE_PRESS_WINDOW_MS, HighRiskAssessment, HighRiskCategory,
    HighRiskRuleConfig, HostScreenActionKind, HostScreenInput, HostScreenResponse,
    HostScreenSafeLog, HostScreenStep, MAX_SCREEN_FRAME_BYTES, PrivacyMaskConfig,
    SCREEN_IDLE_TIMEOUT_MS, ScreenBounds, ScreenFrameMeta, ScreenSessionState,
    USER_TAKEOVER_MOVE_THRESHOLD_PT, assess_high_risk_action, compute_display_topology_key,
    map_frame_to_global, select_target_display,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::bridge::{CapabilityDispatchRequest, HostCapabilityHandler};
use crate::screen::capture_budget::encode_frame_within_budget;
use crate::screen::confirmation::{
    ConfirmResponder, FailClosedTimeoutResponder, request_high_risk_confirmation,
};
use crate::screen::frame_stream::HostScreenFrameStream;
use crate::screen::platform::{HostScreenPlatform, UserInputEvent};
use crate::screen::privacy_mask::apply_privacy_masks;
use crate::screen::stability::{StabilityOptions, wait_for_stable_screen};

#[derive(Debug, Clone)]
pub struct ScreenControllerConfig {
    pub machine_id: String,
    pub label: String,
    pub risk_rules: HighRiskRuleConfig,
    pub privacy_mask: PrivacyMaskConfig,
    pub idle_timeout_ms: u64,
}

impl ScreenControllerConfig {
    pub fn new(machine_id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            machine_id: machine_id.into(),
            label: label.into(),
            risk_rules: HighRiskRuleConfig::default(),
            privacy_mask: PrivacyMaskConfig::default(),
            idle_timeout_ms: SCREEN_IDLE_TIMEOUT_MS,
        }
    }
}

#[derive(Debug, Clone)]
struct BotFrameGeometry {
    display_id: String,
    bounds: ScreenBounds,
    frame_width: u32,
    frame_height: u32,
    topology_key: String,
    voice_auth_epoch: Option<u64>,
    frame_seq: Option<u64>,
}

#[derive(Debug, Clone)]
struct ActiveVoiceSession {
    voice_session_id: String,
    auth_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSessionRequest {
    pub voice_session_id: String,
    pub action: String, // "start" | "stop" | "emergency_stop"
    #[serde(default)]
    pub voice_auth_epoch: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSessionResponse {
    pub ok: bool,
    pub state: ScreenSessionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_epoch: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncFrameRequest {
    pub bot_id: String,
    pub frame_seq: u64,
    pub display: String,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub voice_session_id: Option<String>,
    #[serde(default)]
    pub voice_auth_epoch: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncFrameResponse {
    pub ok: bool,
    pub frame: ScreenFrameMeta,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxListRequest {
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub bundle_id: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub max_items: Option<usize>,
    #[serde(default)]
    pub voice_session_id: Option<String>,
    #[serde(default)]
    pub voice_auth_epoch: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningAppInfo {
    pub app_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    pub pid: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AxListResponse {
    pub items: Vec<AxListItem>,
    pub running_apps: Vec<RunningAppInfo>,
}

struct ControllerState {
    session_state: ScreenSessionState,
    input_monitor_installed: bool,
    bot_frames: HashMap<String, BotFrameGeometry>,
    voice_session: Option<ActiveVoiceSession>,
    last_esc_ms: Option<u64>,
    drive_in_progress: bool,
    drive_move_accum_pt: f64,
    takeover_triggered: bool,
    active_run_cancel: Option<CancellationToken>,
    last_activity: Instant,
    safe_logs: Vec<HostScreenSafeLog>,
}

/// Thread-safe cross-platform screen controller enforcing serial execution & safety boundaries.
pub struct ScreenController {
    config: ScreenControllerConfig,
    platform: Arc<dyn HostScreenPlatform>,
    confirm: Arc<dyn ConfirmResponder>,
    frame_stream: Arc<HostScreenFrameStream>,
    screen_enabled: AtomicBool,
    voice_epoch_counter: AtomicU64,
    /// FIFO execution mutex ensuring at most 1 active `HostScreen` call runs on the host at a time.
    exec_lock: Mutex<()>,
    state: Mutex<ControllerState>,
}

impl ScreenController {
    pub fn new(config: ScreenControllerConfig, platform: Arc<dyn HostScreenPlatform>) -> Self {
        Self {
            config,
            platform,
            confirm: Arc::new(FailClosedTimeoutResponder),
            frame_stream: Arc::new(HostScreenFrameStream::new(false)),
            screen_enabled: AtomicBool::new(true),
            voice_epoch_counter: AtomicU64::new(0),
            exec_lock: Mutex::new(()),
            state: Mutex::new(ControllerState {
                session_state: ScreenSessionState::Idle,
                input_monitor_installed: false,
                bot_frames: HashMap::new(),
                voice_session: None,
                last_esc_ms: None,
                drive_in_progress: false,
                drive_move_accum_pt: 0.0,
                takeover_triggered: false,
                active_run_cancel: None,
                last_activity: Instant::now(),
                safe_logs: Vec::new(),
            }),
        }
    }

    pub fn with_confirm_responder(mut self, responder: Arc<dyn ConfirmResponder>) -> Self {
        self.confirm = responder;
        self
    }

    pub fn with_frame_stream(mut self, stream: Arc<HostScreenFrameStream>) -> Self {
        self.frame_stream = stream;
        self
    }

    pub fn frame_stream(&self) -> &Arc<HostScreenFrameStream> {
        &self.frame_stream
    }

    pub async fn session_state(&self) -> ScreenSessionState {
        self.state.lock().await.session_state
    }

    pub async fn safe_logs(&self) -> Vec<HostScreenSafeLog> {
        self.state.lock().await.safe_logs.clone()
    }

    /// Toggle local screen control switch; turning it off immediately aborts active runs,
    /// releases all keys/buttons, stops the stream, and returns to `idle`.
    pub async fn set_screen_enabled(&self, enabled: bool) {
        self.screen_enabled.store(enabled, Ordering::SeqCst);
        if !enabled {
            self.abort_session_to_idle("screen_off").await;
        }
    }

    /// Recover from `stopped` (`Escx2` / overlay Stop) back to `idle` upon explicit user action.
    pub async fn resume_from_stopped(&self) {
        let mut st = self.state.lock().await;
        if st.session_state == ScreenSessionState::Stopped {
            st.session_state = ScreenSessionState::Idle;
            st.takeover_triggered = false;
            st.last_esc_ms = None;
        }
        drop(st);
        self.platform
            .set_overlay_state(ScreenSessionState::Idle, None)
            .await;
    }

    /// Handle relay disconnect or revocation: abort immediately, release all inputs, return to `idle`.
    pub async fn on_relay_disconnected(&self) {
        self.abort_session_to_idle("machine_disconnected").await;
    }

    /// Check if idle timeout (30s, suspended during active voice session) has expired and clean up.
    pub async fn check_idle_timeout(&self) -> bool {
        let should_idle = {
            let st = self.state.lock().await;
            st.session_state == ScreenSessionState::Active
                && st.voice_session.is_none()
                && st.active_run_cancel.is_none()
                && st.last_activity.elapsed() >= Duration::from_millis(self.config.idle_timeout_ms)
        };
        if should_idle {
            self.abort_session_to_idle("idle").await;
            true
        } else {
            false
        }
    }

    /// Handle an authentic (non-injected) user input event from the OS global input monitor.
    pub async fn handle_user_input_event(&self, event: UserInputEvent) {
        match event {
            UserInputEvent::EscapeKey { timestamp_ms } => {
                let mut trigger_stop = false;
                {
                    let mut st = self.state.lock().await;
                    if st.session_state == ScreenSessionState::Active {
                        if let Some(prev) = st.last_esc_ms
                            && timestamp_ms.saturating_sub(prev) <= ESC_DOUBLE_PRESS_WINDOW_MS
                        {
                            trigger_stop = true;
                            st.last_esc_ms = None;
                        } else {
                            st.last_esc_ms = Some(timestamp_ms);
                        }
                    }
                }
                if trigger_stop {
                    self.enter_stopped("user_stopped").await;
                }
            }
            UserInputEvent::OverlayStopClicked => {
                self.enter_stopped("user_stopped").await;
            }
            UserInputEvent::SystemSuspend => {
                self.abort_session_to_idle("system_suspend").await;
            }
            UserInputEvent::KeyPress { .. } | UserInputEvent::MouseClick { .. } => {
                let trigger_takeover = {
                    let mut st = self.state.lock().await;
                    if st.drive_in_progress {
                        st.takeover_triggered = true;
                        st.bot_frames.clear();
                        if let Some(tok) = &st.active_run_cancel {
                            tok.cancel();
                        }
                        true
                    } else {
                        false
                    }
                };
                if trigger_takeover {
                    self.platform.release_all_inputs().await;
                    self.frame_stream.send_session_end("user_took_over").await;
                }
            }
            UserInputEvent::MouseMoveDelta { dx, dy, .. } => {
                let dist = (dx * dx + dy * dy).sqrt();
                let trigger_takeover = {
                    let mut st = self.state.lock().await;
                    if st.drive_in_progress {
                        st.drive_move_accum_pt += dist;
                        if st.drive_move_accum_pt >= USER_TAKEOVER_MOVE_THRESHOLD_PT {
                            st.takeover_triggered = true;
                            st.bot_frames.clear();
                            if let Some(tok) = &st.active_run_cancel {
                                tok.cancel();
                            }
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if trigger_takeover {
                    self.platform.release_all_inputs().await;
                    self.frame_stream.send_session_end("user_took_over").await;
                }
            }
        }
    }

    async fn enter_stopped(&self, reason: &str) {
        let cancel_tok = {
            let mut st = self.state.lock().await;
            st.session_state = ScreenSessionState::Stopped;
            st.voice_session = None;
            st.bot_frames.clear();
            st.drive_in_progress = false;
            st.active_run_cancel.take()
        };
        if let Some(tok) = cancel_tok {
            tok.cancel();
        }
        self.platform.release_all_inputs().await;
        self.platform
            .set_overlay_state(ScreenSessionState::Stopped, None)
            .await;
        self.frame_stream.send_session_end(reason).await;
    }

    async fn abort_session_to_idle(&self, reason: &str) {
        let (cancel_tok, had_monitor, was_driving) = {
            let mut st = self.state.lock().await;
            st.session_state = ScreenSessionState::Idle;
            st.voice_session = None;
            st.bot_frames.clear();
            let was_driving = std::mem::take(&mut st.drive_in_progress);
            st.takeover_triggered = false;
            let had_monitor = std::mem::take(&mut st.input_monitor_installed);
            (st.active_run_cancel.take(), had_monitor, was_driving)
        };
        if let Some(tok) = cancel_tok {
            tok.cancel();
        }
        // Applying disabled preferences at startup must leave the user's input alone.
        if was_driving {
            self.platform.release_all_inputs().await;
        }
        if had_monitor {
            self.platform.uninstall_input_monitor().await;
        }
        self.platform
            .set_overlay_state(ScreenSessionState::Idle, None)
            .await;
        self.frame_stream.send_session_end(reason).await;
    }

    /// Execute a `HostScreen` request serially (FIFO queue; evicted immediately if caller cancels).
    pub async fn execute_host_screen(
        &self,
        bot_id: &str,
        call_id: &str,
        input: &HostScreenInput,
        caller_cancel: CancellationToken,
    ) -> Result<HostScreenResponse, CoreError> {
        let started = Instant::now();
        let action_names: Vec<String> = input
            .all_steps()
            .into_iter()
            .map(|s| s.action.as_str().to_owned())
            .collect();

        // Wait for our turn in FIFO queue, evicting immediately if caller cancels while queued!
        let _exec_guard = tokio::select! {
            biased;
            _ = caller_cancel.cancelled() => {
                let err = CoreError::conflict("screen_cancelled", "Queued HostScreen call cancelled");
                self.record_safe_log(bot_id, call_id, action_names, started, "cancelled", Some(err.code())).await;
                return Err(err);
            }
            guard = self.exec_lock.lock() => guard,
        };

        let result = self
            .execute_host_screen_locked(bot_id, call_id, input, &caller_cancel)
            .await;

        match &result {
            Ok(_) => {
                self.record_safe_log(bot_id, call_id, action_names, started, "ok", None)
                    .await;
            }
            Err(e) => {
                self.record_safe_log(
                    bot_id,
                    call_id,
                    action_names,
                    started,
                    "error",
                    Some(e.code()),
                )
                .await;
            }
        }
        result
    }

    async fn execute_host_screen_locked(
        &self,
        bot_id: &str,
        call_id: &str,
        input: &HostScreenInput,
        caller_cancel: &CancellationToken,
    ) -> Result<HostScreenResponse, CoreError> {
        input.validate()?;

        if !self.screen_enabled.load(Ordering::SeqCst) {
            return Err(CoreError::conflict(
                "screen_off",
                "Local screen control is turned off on this host",
            ));
        }

        // Check stopped state & voice auth epoch
        {
            let st = self.state.lock().await;
            if st.session_state == ScreenSessionState::Stopped {
                return Err(CoreError::conflict(
                    "user_stopped",
                    "User stopped screen control; resume manually in the desktop overlay",
                ));
            }
            if let Some(vsid) = input.voice_session_id.as_deref() {
                match &st.voice_session {
                    Some(active)
                        if active.voice_session_id == vsid
                            && input.voice_auth_epoch == Some(active.auth_epoch) => {}
                    _ => {
                        return Err(CoreError::conflict(
                            "screen_voice_session_revoked",
                            "Voice screen session or voiceAuthEpoch is no longer valid",
                        ));
                    }
                }
            }
        }

        // Check OS screen recording permission (NEVER return blank wallpaper frame)
        let perms = self.platform.check_permissions().await?;
        if !perms.screen_recording {
            self.platform
                .prompt_permission_guidance("screen_recording")
                .await;
            return Err(CoreError::validation(
                "permission_missing",
                "Screen recording permission is missing; please grant access in System Settings",
            ));
        }

        let steps = input.all_steps();
        let needs_drive = steps.iter().any(|s| s.action.is_drive_input());
        let needs_ax = steps.iter().any(|s| s.action.is_background_ax());
        if needs_ax && !perms.accessibility {
            self.platform
                .prompt_permission_guidance("accessibility")
                .await;
            return Err(CoreError::validation(
                "permission_missing",
                "Accessibility permission is missing for background control",
            ));
        }

        let displays = self.platform.list_displays().await?;
        let topology_key = compute_display_topology_key(&displays);

        // Ensure global input monitor is installed BEFORE any Drive action!
        if needs_drive {
            let already = self.state.lock().await.input_monitor_installed;
            if !already {
                if let Err(e) = self.platform.install_input_monitor().await {
                    return Err(CoreError::unavailable(
                        "input_monitor_unavailable",
                        format!(
                            "Global input monitor unavailable; Drive mode denied: {}",
                            e.message()
                        ),
                    ));
                }
                self.state.lock().await.input_monitor_installed = true;
            }
        }

        // Resolve target display & validate per-bot frame geometry for coordinate actions
        let needs_coords = steps.iter().any(|s| s.action.requires_coordinate_frame());
        let cached_frame = self.state.lock().await.bot_frames.get(bot_id).cloned();

        if needs_coords {
            let Some(ref bf) = cached_frame else {
                return Err(CoreError::validation(
                    "screenshot_required",
                    "No valid screenshot geometry for this bot; call screenshot first",
                ));
            };
            if bf.topology_key != topology_key {
                self.state.lock().await.bot_frames.remove(bot_id);
                return Err(CoreError::validation(
                    "display_changed",
                    "Display topology changed; call screenshot again before sending coordinates",
                ));
            }
            if let Some(req_seq) = input.frame_seq
                && bf.frame_seq != Some(req_seq)
            {
                return Err(CoreError::conflict(
                    "frame_stale",
                    "Voice frame sequence is stale; sync latest frame before acting",
                ));
            }
            if let Some(req_epoch) = input.voice_auth_epoch
                && bf.voice_auth_epoch.is_some()
                && bf.voice_auth_epoch != Some(req_epoch)
            {
                return Err(CoreError::conflict(
                    "screen_voice_session_revoked",
                    "Cached frame belongs to a previous voiceAuthEpoch",
                ));
            }
        }

        let target_display = if let Some(req_disp) = input.display.as_deref() {
            select_target_display(&displays, Some(req_disp))?
        } else if let Some(ref bf) = cached_frame
            && let Ok(d) = select_target_display(&displays, Some(&bf.display_id))
        {
            d
        } else {
            select_target_display(&displays, None)?
        };

        // Transition to `active` session and show capture-excluded border overlay
        let run_cancel = caller_cancel.child_token();
        let was_idle = {
            let mut st = self.state.lock().await;
            let prev_idle = st.session_state == ScreenSessionState::Idle;
            st.session_state = ScreenSessionState::Active;
            st.takeover_triggered = false;
            st.drive_move_accum_pt = 0.0;
            st.active_run_cancel = Some(run_cancel.clone());
            st.last_activity = Instant::now();
            prev_idle
        };
        self.platform
            .set_overlay_state(ScreenSessionState::Active, Some(&target_display.id))
            .await;

        let display_id = target_display.id.clone();
        let display_bounds = target_display.bounds;

        let exec_outcome: Result<HostScreenResponse, CoreError> = async {
            let mut completed_actions: Vec<String> = Vec::new();
            let mut step_error: Option<CoreError> = None;

            for (step_idx, step) in steps.iter().enumerate() {
                if let Err(abort_err) = self.check_aborted(&run_cancel).await {
                    step_error = Some(abort_err);
                    break;
                }

                let global_pos = self.resolve_step_global_pos(bot_id, step).await?;

                // High-risk guard BEFORE executing each step (Fail-Closed on inspection failure!)
                if !step.action.is_read_only_for_risk() {
                    let assessment = match self
                        .platform
                        .inspect_target(global_pos, step.target.as_ref())
                        .await
                    {
                        Ok(inspection) => assess_high_risk_action(
                            step,
                            inspection.as_ref(),
                            &self.config.risk_rules,
                        ),
                        Err(inspect_err) if self.config.risk_rules.enabled => {
                            // Fail-Closed (`P1-5`): inspection failed -> downgrade to NeedsConfirmation!
                            Some(HighRiskAssessment {
                                category: HighRiskCategory::Credentials,
                                reason: format!(
                                    "Target inspection unavailable ({}); fail-closed confirmation required",
                                    inspect_err.code()
                                ),
                                target_summary: format!(
                                    "{} (uninspected target)",
                                    step.action.as_str()
                                ),
                            })
                        }
                        Err(_) => None,
                    };

                    if let Some(assessment) = assessment {
                        if let Some(vsid) = input.voice_session_id.as_deref() {
                            self.frame_stream
                                .send_voice_confirmation(
                                    vsid,
                                    call_id,
                                    assessment.category,
                                    "pending",
                                )
                                .await;
                        }
                        let confirm_res = request_high_risk_confirmation(
                            self.confirm.as_ref(),
                            call_id,
                            input.voice_session_id.as_deref(),
                            &assessment,
                            self.config.risk_rules.clamped_timeout_ms(),
                            &run_cancel,
                        )
                        .await;
                        if let Some(vsid) = input.voice_session_id.as_deref() {
                            self.frame_stream
                                .send_voice_confirmation(
                                    vsid,
                                    call_id,
                                    assessment.category,
                                    "resolved",
                                )
                                .await;
                        }
                        if let Err(err) = confirm_res {
                            step_error = Some(annotate_completed_steps(
                                err,
                                step_idx,
                                &completed_actions,
                            ));
                            break;
                        }
                    }
                }

                if step.action.is_drive_input() {
                    self.state.lock().await.drive_in_progress = true;
                }

                let exec_res = self
                    .execute_single_step(bot_id, step, global_pos, &run_cancel)
                    .await;

                if step.action.is_drive_input() {
                    self.state.lock().await.drive_in_progress = false;
                }

                if let Err(abort_err) = self.check_aborted(&run_cancel).await {
                    self.platform.release_all_inputs().await;
                    step_error = Some(abort_err);
                    break;
                }

                match exec_res {
                    Ok(()) => completed_actions.push(step.action.as_str().to_owned()),
                    Err(err) => {
                        self.platform.release_all_inputs().await;
                        step_error =
                            Some(annotate_completed_steps(err, step_idx, &completed_actions));
                        break;
                    }
                }
            }

            if let Some(err) = step_error {
                return Err(err);
            }

            // Capture final frame (with pixel stability wait when last action is neither wait nor screenshot)
            let last_action = steps
                .last()
                .map(|s| s.action)
                .unwrap_or(HostScreenActionKind::Screenshot);
            let should_wait_stable = !input.skip_stability_wait
                && !matches!(
                    last_action,
                    HostScreenActionKind::Wait | HostScreenActionKind::Screenshot
                );

            let (mut final_raw, stable, stability_note) = if should_wait_stable {
                let stab_opts = if input.voice_session_id.is_some() {
                    StabilityOptions::voice()
                } else {
                    StabilityOptions::normal()
                };
                let res = wait_for_stable_screen(stab_opts, &run_cancel, || {
                    let p = Arc::clone(&self.platform);
                    let did = display_id.clone();
                    async move { p.capture_display_rgba(&did).await }
                })
                .await?;
                (res.frame, Some(res.stable), res.stability_note)
            } else {
                let raw = self.platform.capture_display_rgba(&display_id).await?;
                (raw, None, None)
            };

            // Apply privacy window black-out masks BEFORE JPEG encoding (Fail-Closed `P1-5`!)
            if self.config.privacy_mask.enabled {
                let windows = self
                    .platform
                    .list_visible_windows(&display_id)
                    .await
                    .map_err(|e| {
                        CoreError::unavailable(
                            "privacy_mask_unavailable",
                            format!(
                                "Refusing to return unmasked screenshot because visible window enumeration failed: {}",
                                e.message()
                            ),
                        )
                    })?;
                let _ = apply_privacy_masks(
                    &mut final_raw,
                    display_bounds,
                    &windows,
                    &self.config.privacy_mask,
                );
            }

            let encoded = encode_frame_within_budget(&final_raw, MAX_SCREEN_FRAME_BYTES)?;

            // Update this bot's cached frame geometry
            {
                let mut st = self.state.lock().await;
                let voice_epoch = st.voice_session.as_ref().map(|v| v.auth_epoch);
                st.bot_frames.insert(
                    bot_id.to_owned(),
                    BotFrameGeometry {
                        display_id: display_id.clone(),
                        bounds: display_bounds,
                        frame_width: encoded.width,
                        frame_height: encoded.height,
                        topology_key,
                        voice_auth_epoch: voice_epoch,
                        frame_seq: input.frame_seq,
                    },
                );
                st.last_activity = Instant::now();
            }

            Ok(HostScreenResponse {
                kind: "image".to_owned(),
                data: BASE64_STD.encode(&encoded.jpeg),
                mime_type: "image/jpeg".to_owned(),
                frame: ScreenFrameMeta {
                    display: display_id,
                    width: encoded.width,
                    height: encoded.height,
                    displays,
                },
                actions: completed_actions,
                machine_id: self.config.machine_id.clone(),
                label: self.config.label.clone(),
                stable,
                stability_note,
            })
        }
        .await;

        // Always clean up in-flight state on normal return OR any early `?` error exit!
        let revert_overlay_idle = {
            let mut st = self.state.lock().await;
            st.drive_in_progress = false;
            st.active_run_cancel = None;
            st.last_activity = Instant::now();
            if exec_outcome.is_err()
                && was_idle
                && st.session_state == ScreenSessionState::Active
                && st.voice_session.is_none()
            {
                st.session_state = ScreenSessionState::Idle;
                true
            } else {
                false
            }
        };
        if revert_overlay_idle {
            self.platform
                .set_overlay_state(ScreenSessionState::Idle, None)
                .await;
        }

        exec_outcome
    }

    async fn check_aborted(&self, run_cancel: &CancellationToken) -> Result<(), CoreError> {
        if !self.screen_enabled.load(Ordering::SeqCst) {
            return Err(CoreError::conflict(
                "screen_off",
                "Local screen control was turned off",
            ));
        }
        let st = self.state.lock().await;
        if st.session_state == ScreenSessionState::Stopped {
            return Err(CoreError::conflict(
                "user_stopped",
                "Screen control stopped by user (Escx2 or Stop button)",
            ));
        }
        if st.takeover_triggered {
            return Err(CoreError::conflict(
                "user_took_over",
                "User took over mouse/keyboard input; prior frames invalidated",
            ));
        }
        if run_cancel.is_cancelled() {
            return Err(CoreError::conflict(
                "screen_cancelled",
                "Screen action aborted",
            ));
        }
        Ok(())
    }

    async fn resolve_step_global_pos(
        &self,
        bot_id: &str,
        step: &HostScreenStep,
    ) -> Result<Option<(f64, f64)>, CoreError> {
        let (Some(x), Some(y)) = (step.x, step.y) else {
            return Ok(None);
        };
        let bf = self
            .state
            .lock()
            .await
            .bot_frames
            .get(bot_id)
            .cloned()
            .ok_or_else(|| {
                CoreError::validation(
                    "screenshot_required",
                    "No cached screenshot for coordinate mapping; take a screenshot first",
                )
            })?;
        let mapped = map_frame_to_global(x, y, bf.frame_width, bf.frame_height, bf.bounds)?;
        Ok(Some(mapped))
    }

    async fn execute_single_step(
        &self,
        bot_id: &str,
        step: &HostScreenStep,
        global_pos: Option<(f64, f64)>,
        cancel: &CancellationToken,
    ) -> Result<(), CoreError> {
        match step.action {
            HostScreenActionKind::Screenshot => Ok(()),
            HostScreenActionKind::Wait => {
                let ms = step.duration_ms.unwrap_or(250).min(30_000);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(CoreError::conflict("screen_cancelled", "Wait cancelled")),
                    _ = tokio::time::sleep(Duration::from_millis(ms)) => Ok(()),
                }
            }
            HostScreenActionKind::Click => {
                let (gx, gy) = global_pos.ok_or_else(|| {
                    CoreError::validation("invalid_screen_action", "click requires x, y")
                })?;
                self.platform
                    .drive_click(
                        gx,
                        gy,
                        step.button.as_deref().unwrap_or("left"),
                        step.count.unwrap_or(1),
                        &step.modifiers,
                    )
                    .await
            }
            HostScreenActionKind::Move => {
                let (gx, gy) = global_pos.ok_or_else(|| {
                    CoreError::validation("invalid_screen_action", "move requires x, y")
                })?;
                self.platform.drive_move(gx, gy).await
            }
            HostScreenActionKind::Drag => {
                let bf = self
                    .state
                    .lock()
                    .await
                    .bot_frames
                    .get(bot_id)
                    .cloned()
                    .ok_or_else(|| {
                        CoreError::validation("screenshot_required", "drag requires screenshot")
                    })?;
                let mut pts = Vec::new();
                if let Some(ref path) = step.path {
                    for &(px, py) in path {
                        pts.push(map_frame_to_global(
                            px,
                            py,
                            bf.frame_width,
                            bf.frame_height,
                            bf.bounds,
                        )?);
                    }
                } else if let (Some(x1), Some(y1), Some(x2), Some(y2)) =
                    (step.x, step.y, step.x2, step.y2)
                {
                    pts.push(map_frame_to_global(
                        x1,
                        y1,
                        bf.frame_width,
                        bf.frame_height,
                        bf.bounds,
                    )?);
                    pts.push(map_frame_to_global(
                        x2,
                        y2,
                        bf.frame_width,
                        bf.frame_height,
                        bf.bounds,
                    )?);
                }
                self.platform
                    .drive_drag(&pts, step.hold_duration_ms.unwrap_or(150))
                    .await
            }
            HostScreenActionKind::Type => {
                let text = step.text.as_deref().unwrap_or_default();
                self.platform.drive_type(text).await
            }
            HostScreenActionKind::Key => {
                let key = step.key.as_deref().unwrap_or_default();
                self.platform.drive_key(key, &step.modifiers).await
            }
            HostScreenActionKind::Scroll => {
                let (gx, gy) = global_pos.ok_or_else(|| {
                    CoreError::validation("invalid_screen_action", "scroll requires x, y")
                })?;
                self.platform
                    .drive_scroll(
                        gx,
                        gy,
                        step.direction.as_deref().unwrap_or("down"),
                        step.amount.unwrap_or(3),
                    )
                    .await
            }
            // Background accessibility: STRICTLY never downgrades to Drive!
            HostScreenActionKind::AxPress => {
                self.platform
                    .ax_press(global_pos, step.target.as_ref())
                    .await
            }
            HostScreenActionKind::AxFocus => {
                self.platform
                    .ax_focus(global_pos, step.target.as_ref())
                    .await
            }
            HostScreenActionKind::AxInsertText => {
                let text = step.text.as_deref().unwrap_or_default();
                self.platform
                    .ax_insert_text(global_pos, step.target.as_ref(), text, step.replace)
                    .await
            }
            HostScreenActionKind::FocusApp => {
                self.platform
                    .focus_app(step.app.as_deref(), step.bundle_id.as_deref(), step.pid)
                    .await
            }
        }
    }

    // --- Spec 009 Live Voice Screen Endpoints ---

    /// `POST /v1/screen/voice-session` (`start` | `stop` | `emergency_stop`).
    pub async fn handle_voice_session(
        &self,
        req: &VoiceSessionRequest,
    ) -> Result<VoiceSessionResponse, CoreError> {
        match req.action.as_str() {
            "start" => {
                if !self.screen_enabled.load(Ordering::SeqCst) {
                    return Err(CoreError::conflict("screen_off", "Screen control is off"));
                }
                let perms = self.platform.check_permissions().await?;
                if !perms.screen_recording {
                    return Err(CoreError::validation(
                        "permission_missing",
                        "Screen recording permission missing",
                    ));
                }
                let epoch = self.voice_epoch_counter.fetch_add(1, Ordering::SeqCst) + 1;
                {
                    let mut st = self.state.lock().await;
                    if st.session_state == ScreenSessionState::Stopped {
                        return Err(CoreError::conflict(
                            "user_stopped",
                            "Screen control is stopped; user must resume first",
                        ));
                    }
                    st.session_state = ScreenSessionState::Active;
                    st.voice_session = Some(ActiveVoiceSession {
                        voice_session_id: req.voice_session_id.clone(),
                        auth_epoch: epoch,
                    });
                    st.last_activity = Instant::now();
                }
                self.frame_stream.set_voice_mode(true).await;
                self.platform
                    .set_overlay_state(ScreenSessionState::Active, None)
                    .await;
                Ok(VoiceSessionResponse {
                    ok: true,
                    state: ScreenSessionState::Active,
                    auth_epoch: Some(epoch),
                })
            }
            "stop" => {
                {
                    let mut st = self.state.lock().await;
                    if let Some(ref active) = st.voice_session
                        && active.voice_session_id == req.voice_session_id
                    {
                        st.voice_session = None;
                    }
                    st.last_activity = Instant::now();
                }
                self.frame_stream.set_voice_mode(false).await;
                self.platform.release_all_inputs().await;
                let state = self.state.lock().await.session_state;
                Ok(VoiceSessionResponse {
                    ok: true,
                    state,
                    auth_epoch: None,
                })
            }
            "emergency_stop" => {
                self.enter_stopped("user_stopped").await;
                self.frame_stream.set_voice_mode(false).await;
                Ok(VoiceSessionResponse {
                    ok: true,
                    state: ScreenSessionState::Stopped,
                    auth_epoch: None,
                })
            }
            other => Err(CoreError::validation(
                "invalid_voice_session_action",
                format!("Unsupported voice-session action '{other}'"),
            )),
        }
    }

    /// `POST /v1/screen/sync-frame` — binds a voice-observed frame geometry & `frameSeq` to `botId`.
    pub async fn handle_sync_frame(
        &self,
        req: &SyncFrameRequest,
    ) -> Result<SyncFrameResponse, CoreError> {
        {
            let st = self.state.lock().await;
            if let Some(vsid) = req.voice_session_id.as_deref() {
                match &st.voice_session {
                    Some(active)
                        if active.voice_session_id == vsid
                            && req.voice_auth_epoch == Some(active.auth_epoch) => {}
                    _ => {
                        return Err(CoreError::conflict(
                            "screen_voice_session_revoked",
                            "Voice session epoch revoked or mismatched",
                        ));
                    }
                }
            }
        }

        let displays = self.platform.list_displays().await?;
        let display = select_target_display(&displays, Some(&req.display))?;
        let topo = compute_display_topology_key(&displays);

        {
            let mut st = self.state.lock().await;
            st.bot_frames.insert(
                req.bot_id.clone(),
                BotFrameGeometry {
                    display_id: display.id.clone(),
                    bounds: display.bounds,
                    frame_width: req.width,
                    frame_height: req.height,
                    topology_key: topo,
                    voice_auth_epoch: req.voice_auth_epoch,
                    frame_seq: Some(req.frame_seq),
                },
            );
        }

        Ok(SyncFrameResponse {
            ok: true,
            frame: ScreenFrameMeta {
                display: display.id.clone(),
                width: req.width,
                height: req.height,
                displays,
            },
        })
    }

    /// `POST /v1/screen/ax-list` — returns up to 40 sanitized AX controls (secure fields stripped
    /// of `title` and `identifier`) + up to 30 running apps.
    pub async fn handle_ax_list(&self, req: &AxListRequest) -> Result<AxListResponse, CoreError> {
        if let Some(vsid) = req.voice_session_id.as_deref() {
            let st = self.state.lock().await;
            match &st.voice_session {
                Some(active)
                    if active.voice_session_id == vsid
                        && req.voice_auth_epoch == Some(active.auth_epoch) => {}
                _ => {
                    return Err(CoreError::conflict(
                        "screen_voice_session_revoked",
                        "Voice session epoch revoked or mismatched",
                    ));
                }
            }
        }

        let cap = req.max_items.unwrap_or(40).min(40);
        let raw_items = self
            .platform
            .list_ax_items(req.app.as_deref(), req.bundle_id.as_deref(), req.pid, cap)
            .await?;

        // Enforce password/secure control redaction & top-to-bottom, left-to-right ordering
        let mut items: Vec<AxListItem> = raw_items
            .into_iter()
            .take(cap)
            .map(AxListItem::sanitized)
            .collect();
        items.sort_by(|a, b| {
            a.bounds
                .y
                .total_cmp(&b.bounds.y)
                .then_with(|| a.bounds.x.total_cmp(&b.bounds.x))
        });
        for (i, item) in items.iter_mut().enumerate() {
            item.idx = i;
        }

        let running_apps: Vec<RunningAppInfo> = self
            .platform
            .list_running_apps()
            .await
            .unwrap_or_default()
            .into_iter()
            .take(30)
            .map(|(app_name, bundle_id, pid)| RunningAppInfo {
                app_name,
                bundle_id,
                pid,
            })
            .collect();

        Ok(AxListResponse {
            items,
            running_apps,
        })
    }

    async fn record_safe_log(
        &self,
        bot_id: &str,
        call_id: &str,
        actions: Vec<String>,
        started: Instant,
        result: &str,
        reason_code: Option<&str>,
    ) {
        let log = HostScreenSafeLog {
            machine_id: self.config.machine_id.clone(),
            bot_id: bot_id.to_owned(),
            call_id: call_id.to_owned(),
            actions,
            duration_ms: started.elapsed().as_millis() as u64,
            result: result.to_owned(),
            reason_code: reason_code.map(str::to_owned),
        };
        // Structurally impossible to log screenshot bytes, typed text, or control titles!
        tracing::info!(
            target: "botseat.host_bridge.host_screen",
            machine_id = %log.machine_id,
            bot_id = %log.bot_id,
            call_id = %log.call_id,
            duration_ms = log.duration_ms,
            result = %log.result,
            reason_code = ?log.reason_code,
            "HostScreen call finished"
        );
        self.state.lock().await.safe_logs.push(log);
    }
}

fn annotate_completed_steps(err: CoreError, step_idx: usize, completed: &[String]) -> CoreError {
    if completed.is_empty() {
        return err;
    }
    CoreError::conflict(
        err.code(),
        format!(
            "{} (failed at step {}, {} prior step(s) already completed: [{}]; do not replay completed steps)",
            err.message(),
            step_idx + 1,
            completed.len(),
            completed.join(", ")
        ),
    )
}

#[async_trait]
impl HostCapabilityHandler for ScreenController {
    async fn handle(
        &self,
        req: &CapabilityDispatchRequest,
        cancel: CancellationToken,
    ) -> Result<Value, CoreError> {
        let input: HostScreenInput =
            serde_json::from_value(req.arguments.clone()).map_err(|e| {
                CoreError::validation(
                    "invalid_screen_action",
                    format!("Invalid HostScreen args: {e}"),
                )
            })?;
        let resp = self
            .execute_host_screen(&req.bot_id, &req.call_id, &input, cancel)
            .await?;
        serde_json::to_value(resp)
            .map_err(|e| CoreError::unavailable("serialize_error", e.to_string()))
    }
}
