//! Safe host screen control proxy (`LiveVoiceScreen` + `LiveScreenBridge`, `FP-070`):
//! - 1fps changed-frame throttling & 3s stream stall -> `degraded` state reporting
//! - Sanitized AX control table: max 80 controls, normalized `0..1000` coords, strictly strips
//!   password/secure field values (`secure: true` only, zero plaintext value!)
//! - Serialized action queue supporting `sequence` macros up to 32 steps
//! - Model-free `<200ms` emergency stop phrase matching & local instant screen commands
//! - Single safety gate shared by both `GeminiLiveSession` and `CascadedVoiceBrain`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use botseat_core::ids::sha256_hex;
use botseat_core::voice::{
    InstantScreenCommand, InstantScreenKey, ScreenControlStateKind, ScrollDirection,
    emergency_stop_debounce_ms, match_emergency_stop_phrase, parse_instant_screen_command,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, broadcast, mpsc};
use uuid::Uuid;

use crate::host_bridge::HostScreenLatestFrame;

pub const MAX_AX_CONTROLS: usize = 80;
pub const MAX_SCREEN_SEQUENCE_STEPS: usize = 32;
pub const SCREEN_FRAME_MIN_INTERVAL_MS: u64 = 1_000; // 1 fps
pub const SCREEN_FRAME_STALL_DEGRADED_MS: u64 = 3_000;

/// Raw accessibility control reported by macOS host (`Spec 013`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawAxControl {
    pub idx: usize,
    pub role: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub value: Option<String>,
    pub x: i32,
    pub y: i32,
    #[serde(default)]
    pub secure: bool,
}

/// Sanitized AX control passed to `RealtimeVoiceBrain` (guaranteed password-safe & normalized `0..=1000`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SanitizedAxControl {
    pub idx: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    pub secure: bool,
}

/// Sanitize raw AX controls (`<= 80`, normalized `0..=1000`, strip all text/value for `secure` /
/// `AXSecureTextField` leaving strictly `{ idx, secure: true }`).
pub fn sanitize_ax_controls(raw: &[RawAxControl]) -> Vec<SanitizedAxControl> {
    raw.iter()
        .take(MAX_AX_CONTROLS)
        .map(|c| {
            let is_secure = c.secure
                || c.role.eq_ignore_ascii_case("AXSecureTextField")
                || c.role.to_ascii_lowercase().contains("password");
            if is_secure {
                SanitizedAxControl {
                    idx: c.idx,
                    role: None,
                    title: None,
                    value: None,
                    x: None,
                    y: None,
                    secure: true,
                }
            } else {
                SanitizedAxControl {
                    idx: c.idx,
                    role: Some(c.role.clone()),
                    title: (!c.title.is_empty()).then(|| c.title.clone()),
                    value: c.value.clone(),
                    x: Some(c.x.clamp(0, 1000)),
                    y: Some(c.y.clamp(0, 1000)),
                    secure: false,
                }
            }
        })
        .collect()
}

/// Outcome returned by the host machine bridge (`Spec 013`) for a screen control action.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenActionOutcome {
    pub ok: bool,
    pub status: String,
    #[serde(default)]
    pub reason_code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

/// Host machine screen relay bridge trait (implemented by `Spec 013` relay in production and
/// deterministic mocks in tests).
#[async_trait]
pub trait LiveScreenBridge: Send + Sync {
    /// Returns `true` only when a real host screen relay bridge is connected and operable.
    /// `DisconnectedScreenBridge` returns `false` so capabilities are never misreported.
    fn is_connected(&self) -> bool {
        true
    }

    /// Async context-aware availability check (used by `HostBridgeLiveScreenBridge` to check
    /// online authorized desktop machines for the owner/bot in personal space).
    async fn is_available_for_context(
        &self,
        _owner_user_id: Option<&str>,
        _bot_id: Option<Uuid>,
    ) -> bool {
        self.is_connected()
    }

    /// Resolve the concrete target machine identifier when enabling screen control.
    async fn resolve_machine_id(
        &self,
        requested_machine_id: Option<&str>,
    ) -> Result<Option<String>, String> {
        Ok(requested_machine_id.map(str::to_owned))
    }

    async fn set_voice_session(
        &self,
        machine_id: Option<&str>,
        session_id: &str,
        enabled: bool,
    ) -> ScreenActionOutcome;

    /// Synchronize a voice-observed frame geometry (`POST /v1/screen/sync-frame`) to the host.
    async fn sync_frame(
        &self,
        _machine_id: Option<&str>,
        _session_id: &str,
        _frame_seq: u64,
        _display: &str,
        _width: u32,
        _height: u32,
    ) -> ScreenActionOutcome {
        ScreenActionOutcome {
            ok: true,
            status: "ok".to_owned(),
            reason_code: None,
            message: None,
        }
    }

    async fn fetch_ax_controls(
        &self,
        machine_id: Option<&str>,
    ) -> Result<Vec<RawAxControl>, String>;

    async fn execute_action(&self, machine_id: Option<&str>, action: &Value)
    -> ScreenActionOutcome;

    async fn emergency_stop(&self, machine_id: Option<&str>, reason: &str);

    /// Subscribe to real-time in-memory screen frames published by the target host machine.
    async fn subscribe_frames(
        &self,
        _machine_id: Option<&str>,
    ) -> Option<(Uuid, Uuid, mpsc::Receiver<HostScreenLatestFrame>)> {
        None
    }

    /// Unsubscribe a previously registered internal frame subscriber.
    async fn unsubscribe_frames(&self, _machine_id: Uuid, _sub_id: Uuid) {}

    /// Subscribe to host machine / grant revocation notifications `(machine_id, reason)`.
    fn subscribe_revocations(&self) -> Option<broadcast::Receiver<(Uuid, String)>> {
        None
    }
}

/// Default bridge when no host macOS screen bridge is connected.
#[derive(Default)]
pub struct DisconnectedScreenBridge;

#[async_trait]
impl LiveScreenBridge for DisconnectedScreenBridge {
    fn is_connected(&self) -> bool {
        false
    }

    async fn set_voice_session(
        &self,
        _machine_id: Option<&str>,
        _session_id: &str,
        _enabled: bool,
    ) -> ScreenActionOutcome {
        ScreenActionOutcome {
            ok: false,
            status: "screen_off".to_owned(),
            reason_code: Some("screen_off".to_owned()),
            message: Some("Host desktop screen bridge is not connected".to_owned()),
        }
    }

    async fn fetch_ax_controls(
        &self,
        _machine_id: Option<&str>,
    ) -> Result<Vec<RawAxControl>, String> {
        Err("screen_off".to_owned())
    }

    async fn execute_action(
        &self,
        _machine_id: Option<&str>,
        _action: &Value,
    ) -> ScreenActionOutcome {
        ScreenActionOutcome {
            ok: false,
            status: "screen_off".to_owned(),
            reason_code: Some("screen_off".to_owned()),
            message: Some("Host desktop screen bridge is not connected".to_owned()),
        }
    }

    async fn emergency_stop(&self, _machine_id: Option<&str>, _reason: &str) {}
}

struct ScreenState {
    enabled: bool,
    state: ScreenControlStateKind,
    machine_id: Option<String>,
    instant_commands_enabled: bool,
    control_version: u64,
    controls: Vec<SanitizedAxControl>,
    last_frame_hash: Option<String>,
    last_frame_pushed_at: Option<Instant>,
    last_frame_received_at: Option<Instant>,
    last_instant_handled_turn: Option<String>,
    last_emergency_stop_at: Option<Instant>,
}

/// Single authoritative screen-control safety proxy for a live voice session.
pub struct LiveVoiceScreen {
    session_id: String,
    is_enterprise: bool,
    bridge: Arc<dyn LiveScreenBridge>,
    emergency_stop_debounce_override_ms: Option<u64>,
    state: Mutex<ScreenState>,
    action_lock: Mutex<()>,
}

impl LiveVoiceScreen {
    pub fn new(session_id: String, is_enterprise: bool, bridge: Arc<dyn LiveScreenBridge>) -> Self {
        Self {
            session_id,
            is_enterprise,
            bridge,
            emergency_stop_debounce_override_ms: None,
            state: Mutex::new(ScreenState {
                enabled: false,
                state: ScreenControlStateKind::Off,
                machine_id: None,
                instant_commands_enabled: true,
                control_version: 0,
                controls: Vec::new(),
                last_frame_hash: None,
                last_frame_pushed_at: None,
                last_frame_received_at: None,
                last_instant_handled_turn: None,
                last_emergency_stop_at: None,
            }),
            action_lock: Mutex::new(()),
        }
    }

    pub fn with_emergency_stop_debounce_ms(mut self, ms: u64) -> Self {
        self.emergency_stop_debounce_override_ms = Some(ms);
        self
    }

    pub fn is_bridge_connected(&self) -> bool {
        self.bridge.is_connected()
    }

    pub async fn is_enabled(&self) -> bool {
        self.state.lock().await.enabled
    }

    pub async fn current_state(&self) -> (bool, ScreenControlStateKind, Option<String>) {
        let st = self.state.lock().await;
        (st.enabled, st.state, st.machine_id.clone())
    }

    /// Enable or disable voice screen control. Enterprise space is unconditionally rejected with
    /// `screen_space_unsupported`.
    pub async fn set_enabled(
        &self,
        enabled: bool,
        machine_id: Option<String>,
        instant_commands: Option<bool>,
    ) -> (bool, ScreenControlStateKind, Option<String>) {
        if self.is_enterprise {
            let mut st = self.state.lock().await;
            st.enabled = false;
            st.state = ScreenControlStateKind::Off;
            return (
                false,
                ScreenControlStateKind::Off,
                Some("screen_space_unsupported".to_owned()),
            );
        }

        if !enabled {
            let mid = {
                let mut st = self.state.lock().await;
                st.enabled = false;
                st.state = ScreenControlStateKind::Off;
                st.machine_id.clone()
            };
            let _ = self
                .bridge
                .set_voice_session(mid.as_deref(), &self.session_id, false)
                .await;
            return (
                false,
                ScreenControlStateKind::Off,
                Some("screen_off".to_owned()),
            );
        }

        let resolved_machine_id = match self.bridge.resolve_machine_id(machine_id.as_deref()).await
        {
            Ok(mid) => mid,
            Err(reason) => {
                let mut st = self.state.lock().await;
                st.enabled = false;
                st.state = ScreenControlStateKind::Off;
                return (false, ScreenControlStateKind::Off, Some(reason));
            }
        };

        let outcome = self
            .bridge
            .set_voice_session(resolved_machine_id.as_deref(), &self.session_id, true)
            .await;
        let mut st = self.state.lock().await;
        if let Some(ic) = instant_commands {
            st.instant_commands_enabled = ic;
        }
        if outcome.ok {
            st.enabled = true;
            st.state = ScreenControlStateKind::Active;
            st.machine_id = resolved_machine_id;
            st.last_frame_received_at = Some(Instant::now());
            (true, ScreenControlStateKind::Active, None)
        } else {
            st.enabled = false;
            st.state = ScreenControlStateKind::Off;
            (
                false,
                ScreenControlStateKind::Off,
                outcome.reason_code.or(Some(outcome.status)),
            )
        }
    }

    /// Synchronize observed frame geometry with the host screen controller (`sync-frame`).
    pub async fn sync_frame(
        &self,
        frame_seq: u64,
        display: &str,
        width: u32,
        height: u32,
    ) -> ScreenActionOutcome {
        if self.is_enterprise {
            return ScreenActionOutcome {
                ok: false,
                status: "screen_space_unsupported".to_owned(),
                reason_code: Some("screen_space_unsupported".to_owned()),
                message: Some("Host screen control is disabled in enterprise space".to_owned()),
            };
        }
        let mid = self.state.lock().await.machine_id.clone();
        self.bridge
            .sync_frame(
                mid.as_deref(),
                &self.session_id,
                frame_seq,
                display,
                width,
                height,
            )
            .await
    }

    /// Subscribe to real-time in-memory frames for the currently bound host machine.
    pub async fn subscribe_frames(
        &self,
    ) -> Option<(Uuid, Uuid, mpsc::Receiver<HostScreenLatestFrame>)> {
        let mid = self.state.lock().await.machine_id.clone();
        self.bridge.subscribe_frames(mid.as_deref()).await
    }

    /// Unsubscribe from real-time host frames.
    pub async fn unsubscribe_frames(&self, machine_id: Uuid, sub_id: Uuid) {
        self.bridge.unsubscribe_frames(machine_id, sub_id).await;
    }

    /// Subscribe to host revocation broadcasts from the underlying bridge.
    pub fn subscribe_revocations(&self) -> Option<broadcast::Receiver<(Uuid, String)>> {
        self.bridge.subscribe_revocations()
    }

    /// Immediately converge local screen state to `Off` when the bound host machine or grant is revoked.
    /// Returns `Some(machine_id)` if this session was actively bound to `revoked_machine_id`.
    pub async fn handle_host_revoked(&self, revoked_machine_id: Uuid) -> Option<String> {
        let mut st = self.state.lock().await;
        let matches_bound = st
            .machine_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok())
            .is_some_and(|mid| mid == revoked_machine_id);
        if !st.enabled || !matches_bound {
            return None;
        }
        st.enabled = false;
        st.state = ScreenControlStateKind::Off;
        st.machine_id.clone()
    }

    /// Re-verify whether the currently bound host machine is still online and authorized
    /// (called on revocation broadcast lag, `P2-5`). If no longer eligible, immediately
    /// converges state to `Off` and returns `Some((machine_id, reason_code))`.
    pub async fn verify_bound_machine_or_revoke(&self) -> Option<(String, String)> {
        let bound_mid = {
            let st = self.state.lock().await;
            if !st.enabled {
                return None;
            }
            st.machine_id.clone()?
        };
        if let Err(reason) = self.bridge.resolve_machine_id(Some(&bound_mid)).await {
            let mut st = self.state.lock().await;
            if st.enabled && st.machine_id.as_deref() == Some(bound_mid.as_str()) {
                st.enabled = false;
                st.state = ScreenControlStateKind::Off;
                return Some((bound_mid, reason));
            }
        }
        None
    }

    /// Refresh and sanitize AX controls, bumping `controlVersion` monotonically.
    pub async fn refresh_controls(&self) -> Result<(u64, String), String> {
        let mid = self.state.lock().await.machine_id.clone();
        let raw = self.bridge.fetch_ax_controls(mid.as_deref()).await?;
        let sanitized = sanitize_ax_controls(&raw);
        let mut st = self.state.lock().await;
        st.control_version = st.control_version.saturating_add(1);
        let ver = st.control_version;
        st.controls = sanitized;
        let summary = format_ax_summary(ver, &st.controls);
        Ok((ver, summary))
    }

    pub async fn current_ax_summary(&self) -> String {
        let st = self.state.lock().await;
        format_ax_summary(st.control_version, &st.controls)
    }

    /// Accept a raw JPEG frame from host stream, enforcing 1fps throttle and change-only dedup.
    /// Returns `Some((jpeg_base64, ax_summary))` when the frame should be pushed to the brain.
    pub async fn ingest_host_frame(&self, jpeg_bytes: &[u8]) -> Option<(String, String)> {
        self.ingest_host_frame_with_recovery(jpeg_bytes).await.0
    }

    /// Same as `ingest_host_frame`, also returning `true` if the screen state recovered from
    /// `Degraded` back to `Active`.
    pub async fn ingest_host_frame_with_recovery(
        &self,
        jpeg_bytes: &[u8],
    ) -> (Option<(String, String)>, bool) {
        let now = Instant::now();
        let digest = sha256_hex(jpeg_bytes);
        let mut st = self.state.lock().await;
        if !st.enabled {
            return (None, false);
        }
        st.last_frame_received_at = Some(now);
        let recovered = if st.state == ScreenControlStateKind::Degraded {
            st.state = ScreenControlStateKind::Active;
            true
        } else {
            false
        };
        if st.last_frame_hash.as_deref() == Some(&digest) {
            return (None, recovered);
        }
        if let Some(prev) = st.last_frame_pushed_at
            && now.duration_since(prev) < Duration::from_millis(SCREEN_FRAME_MIN_INTERVAL_MS)
        {
            return (None, recovered);
        }
        st.last_frame_hash = Some(digest);
        st.last_frame_pushed_at = Some(now);
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, jpeg_bytes);
        let ax = format_ax_summary(st.control_version, &st.controls);
        (Some((b64, ax)), recovered)
    }

    /// Check if active screen frame stream has stalled > 3s -> mark `degraded`.
    pub async fn check_frame_stall(&self) -> bool {
        let mut st = self.state.lock().await;
        if !st.enabled || st.state != ScreenControlStateKind::Active {
            return false;
        }
        if let Some(last) = st.last_frame_received_at
            && last.elapsed() >= Duration::from_millis(SCREEN_FRAME_STALL_DEGRADED_MS)
        {
            st.state = ScreenControlStateKind::Degraded;
            return true;
        }
        false
    }

    /// Synchronously match an emergency stop phrase with debounce and transition local screen
    /// state to `Stopped`, returning `Some(machine_id)` WITHOUT waiting on host relay I/O (`P2-3`).
    pub async fn mark_emergency_stop_if_matched(&self, text: &str) -> Option<Option<String>> {
        if !match_emergency_stop_phrase(text) {
            return None;
        }
        let is_punctuated = text.trim().ends_with(['。', '！', '!', '.', '？', '?']);
        let mut st = self.state.lock().await;
        if !st.enabled {
            return None;
        }
        let is_acting = st.state == ScreenControlStateKind::Active;
        let debounce_ms = self
            .emergency_stop_debounce_override_ms
            .unwrap_or_else(|| emergency_stop_debounce_ms(is_punctuated, is_acting));
        if debounce_ms > 0
            && let Some(last) = st.last_emergency_stop_at
            && last.elapsed() < Duration::from_millis(debounce_ms)
        {
            return None;
        }
        st.last_emergency_stop_at = Some(Instant::now());
        st.state = ScreenControlStateKind::Stopped;
        Some(st.machine_id.clone())
    }

    /// Dispatch the host-side emergency stop signal over `LiveScreenBridge`.
    pub async fn dispatch_emergency_stop(&self, machine_id: Option<&str>, reason: &str) {
        self.bridge.emergency_stop(machine_id, reason).await;
    }

    /// Model-free `<200ms` emergency stop check on streaming `partial` or `final` transcripts.
    /// Applies `emergency_stop_debounce_ms(is_punctuated, is_active)` so repeated partial frames
    /// do not spam the host bridge. Returns `true` if emergency stop was executed immediately.
    pub async fn hear_emergency_stop(&self, text: &str) -> bool {
        let Some(mid) = self.mark_emergency_stop_if_matched(text).await else {
            return false;
        };
        self.dispatch_emergency_stop(mid.as_deref(), "user_stopped")
            .await;
        true
    }

    /// Immediately execute `emergency_stop` on the host bridge and transition screen state to `stopped`.
    pub async fn trigger_emergency_stop(&self, reason: &str) {
        let mid = {
            let mut st = self.state.lock().await;
            st.state = ScreenControlStateKind::Stopped;
            st.machine_id.clone()
        };
        self.bridge.emergency_stop(mid.as_deref(), reason).await;
    }

    /// Try to match and execute a local high-frequency instant command on `final` transcript,
    /// marking the turn so the model does not execute it twice.
    pub async fn try_execute_instant_command(
        &self,
        turn_id: &str,
        text: &str,
    ) -> Option<ScreenActionOutcome> {
        let (enabled, ic_enabled, mid) = {
            let st = self.state.lock().await;
            if st.last_instant_handled_turn.as_deref() == Some(turn_id) {
                return None;
            }
            (
                st.enabled && st.state == ScreenControlStateKind::Active,
                st.instant_commands_enabled,
                st.machine_id.clone(),
            )
        };
        if !enabled || !ic_enabled {
            return None;
        }
        let cmd = parse_instant_screen_command(text)?;
        let action_json = match cmd {
            InstantScreenCommand::Scroll { direction, amount } => json!({
                "action": "scroll",
                "direction": match direction {
                    ScrollDirection::Up => "up",
                    ScrollDirection::Down => "down",
                },
                "amount": amount,
            }),
            InstantScreenCommand::Key { key } => json!({
                "action": "key",
                "key": match key {
                    InstantScreenKey::Undo => "cmd+z",
                    InstantScreenKey::Enter => "enter",
                    InstantScreenKey::Back => "cmd+[",
                }
            }),
        };

        self.state.lock().await.last_instant_handled_turn = Some(turn_id.to_owned());
        let _guard = self.action_lock.lock().await;
        Some(
            self.bridge
                .execute_action(mid.as_deref(), &action_json)
                .await,
        )
    }

    /// Execute a serialized `host_screen` action (validating `sequence` <= 32 steps).
    pub async fn execute_host_screen_action(&self, args: &Value) -> ScreenActionOutcome {
        if self.is_enterprise {
            return ScreenActionOutcome {
                ok: false,
                status: "screen_space_unsupported".to_owned(),
                reason_code: Some("screen_space_unsupported".to_owned()),
                message: Some("Host screen control is disabled in enterprise space".to_owned()),
            };
        }
        let (enabled, state, mid) = {
            let st = self.state.lock().await;
            (st.enabled, st.state, st.machine_id.clone())
        };
        if !enabled {
            return ScreenActionOutcome {
                ok: false,
                status: "screen_off".to_owned(),
                reason_code: Some("screen_off".to_owned()),
                message: Some("Screen control is not enabled".to_owned()),
            };
        }
        if state == ScreenControlStateKind::Stopped {
            return ScreenActionOutcome {
                ok: false,
                status: "user_stopped".to_owned(),
                reason_code: Some("user_stopped".to_owned()),
                message: Some("Screen control is paused after user stop".to_owned()),
            };
        }

        // Enforce max 32 steps for `sequence` macro
        if args.get("action").and_then(Value::as_str) == Some("sequence")
            && let Some(steps) = args.get("steps").and_then(Value::as_array)
            && steps.len() > MAX_SCREEN_SEQUENCE_STEPS
        {
            return ScreenActionOutcome {
                ok: false,
                status: "invalid_action".to_owned(),
                reason_code: Some("sequence_limit_exceeded".to_owned()),
                message: Some(format!(
                    "Screen action sequence exceeds max {MAX_SCREEN_SEQUENCE_STEPS} steps"
                )),
            };
        }

        let _guard = self.action_lock.lock().await;
        self.bridge.execute_action(mid.as_deref(), args).await
    }
}

fn format_ax_summary(version: u64, controls: &[SanitizedAxControl]) -> String {
    if controls.is_empty() {
        return String::new();
    }
    let items = serde_json::to_string(controls).unwrap_or_else(|_| "[]".to_owned());
    format!("controlVersion={version}\n{items}")
}
