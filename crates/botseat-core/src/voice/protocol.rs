//! `botseat-voice.v1` WebSocket control messages, HTTP request/response DTOs,
//! capability negotiation, routing resolution, and privacy-safe log metadata.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::enums::VoiceSessionStatus;
use crate::voice::frame::{
    VOICE_CHANNELS, VOICE_FRAME_MS, VOICE_INPUT_SAMPLE_RATE, VOICE_MAX_SESSION_MS,
    VOICE_MAX_TURN_MS, VOICE_OUTPUT_SAMPLE_RATE, VOICE_PROTOCOL_VERSION,
};

pub const VOICE_CANDIDATE_HOLD_MAX_MS: u64 = 2_000;
pub const VOICE_LOCAL_CATALOG_VERSION: &str = "2026.12.15-v1";

/// Idempotent `channel_messages.client_id` for a voice turn.
pub fn voice_turn_client_id(session_id: Uuid, turn_id: &str) -> String {
    format!("voice:{session_id}:{turn_id}")
}

/// Optional capability flags negotiated during `hello` / `ready`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VoiceFeature {
    SplitSpeech,
    PauseOutput,
    PushToTalk,
    ManagedModels,
    ScreenControl,
}

/// Intersect client-declared features with server-supported features, preserving server order.
pub fn intersect_features(
    client: Option<&[VoiceFeature]>,
    server: &[VoiceFeature],
) -> Vec<VoiceFeature> {
    let Some(declared) = client else {
        return Vec::new();
    };
    server
        .iter()
        .copied()
        .filter(|f| declared.contains(f))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceInputMode {
    #[default]
    Open,
    Hold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceVadKind {
    #[default]
    Energy,
    Silero,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RealtimeVoiceMode {
    #[default]
    Auto,
    Live,
    Cascaded,
    Classic,
}

impl RealtimeVoiceMode {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Live => "live",
            Self::Cascaded => "cascaded",
            Self::Classic => "classic",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceProviderKind {
    Volcengine,
    Deepgram,
    Gemini,
    Compatible,
    Managed,
}

impl VoiceProviderKind {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Volcengine => "volcengine",
            Self::Deepgram => "deepgram",
            Self::Gemini => "gemini",
            Self::Compatible => "compatible",
            Self::Managed => "managed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceRetentionPolicy {
    Release,
    #[default]
    Balanced,
    Resident,
}

impl VoiceRetentionPolicy {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Balanced => "balanced",
            Self::Resident => "resident",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceDataLocation {
    LocalManaged,
    CustomCompatible,
    Cloud,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioStopReason {
    BargeIn,
    Stop,
    Cancel,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceModelStage {
    Stt,
    Tts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceModelStatusKind {
    Loading,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScreenControlStateKind {
    Off,
    Active,
    Stopped,
    Degraded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceBackgroundTaskStatus {
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceAudioConfig {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u8,
    pub frame_ms: u32,
}

impl VoiceAudioConfig {
    pub fn default_input() -> Self {
        Self {
            codec: "opus".to_owned(),
            sample_rate: VOICE_INPUT_SAMPLE_RATE,
            channels: VOICE_CHANNELS,
            frame_ms: VOICE_FRAME_MS,
        }
    }

    pub fn default_output() -> Self {
        Self {
            codec: "opus".to_owned(),
            sample_rate: VOICE_OUTPUT_SAMPLE_RATE,
            channels: VOICE_CHANNELS,
            frame_ms: VOICE_FRAME_MS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSessionLimits {
    pub max_session_ms: u64,
    pub max_turn_ms: u64,
}

impl Default for VoiceSessionLimits {
    fn default() -> Self {
        Self {
            max_session_ms: VOICE_MAX_SESSION_MS,
            max_turn_ms: VOICE_MAX_TURN_MS,
        }
    }
}

/// Client -> Server WebSocket control message envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceClientEnvelope {
    pub version: u8,
    pub session_id: String,
    pub sequence: u64,
    #[serde(flatten)]
    pub payload: VoiceClientPayload,
}

/// Client -> Server WebSocket control payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum VoiceClientPayload {
    #[serde(rename = "hello", rename_all = "camelCase")]
    Hello {
        #[serde(default)]
        echo_cancellation: bool,
        #[serde(default)]
        features: Option<Vec<VoiceFeature>>,
        #[serde(default)]
        input_mode: Option<VoiceInputMode>,
    },
    #[serde(rename = "client_ready")]
    ClientReady,
    #[serde(rename = "ping")]
    Ping,
    #[serde(rename = "playback.ack", rename_all = "camelCase")]
    PlaybackAck {
        generation: u32,
        frame_sequence: u32,
    },
    #[serde(rename = "stop")]
    Stop,
    #[serde(rename = "cancel_turn", rename_all = "camelCase")]
    CancelTurn {
        #[serde(default)]
        turn_id: Option<String>,
    },
    #[serde(rename = "input.mode", rename_all = "camelCase")]
    InputMode { mode: VoiceInputMode },
    #[serde(rename = "ptt.start", rename_all = "camelCase")]
    PttStart { press_id: String },
    #[serde(rename = "ptt.end", rename_all = "camelCase")]
    PttEnd { press_id: String },
    #[serde(rename = "ptt.cancel", rename_all = "camelCase")]
    PttCancel { press_id: String },
    #[serde(rename = "screen_control.set", rename_all = "camelCase")]
    ScreenControlSet {
        enabled: bool,
        #[serde(default)]
        machine_id: Option<String>,
        #[serde(default)]
        instant_commands: Option<bool>,
    },
}

impl VoiceClientPayload {
    /// Messages that bypass the ordered audio/turn queue so slow STT/LLM never stalls control.
    pub const fn is_fast_path(&self) -> bool {
        matches!(
            self,
            Self::Ping | Self::PlaybackAck { .. } | Self::Stop | Self::CancelTurn { .. }
        )
    }
}

/// Server -> Client WebSocket control message envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceServerEnvelope {
    pub version: u8,
    pub session_id: String,
    pub sequence: u64,
    #[serde(flatten)]
    pub payload: VoiceServerPayload,
}

impl VoiceServerEnvelope {
    pub fn new(session_id: impl Into<String>, sequence: u64, payload: VoiceServerPayload) -> Self {
        Self {
            version: VOICE_PROTOCOL_VERSION,
            session_id: session_id.into(),
            sequence,
            payload,
        }
    }
}

/// Server -> Client WebSocket control payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum VoiceServerPayload {
    #[serde(rename = "ready", rename_all = "camelCase")]
    Ready {
        input: VoiceAudioConfig,
        output: VoiceAudioConfig,
        echo_cancellation: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        features: Option<Vec<VoiceFeature>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        input_mode: Option<VoiceInputMode>,
        #[serde(skip_serializing_if = "Option::is_none")]
        vad_mode: Option<VoiceVadKind>,
        #[serde(skip_serializing_if = "Option::is_none")]
        vad_fallback_reason: Option<String>,
    },
    #[serde(rename = "session.state", rename_all = "camelCase")]
    SessionState { state: VoiceSessionStatus },
    #[serde(rename = "input.mode_ack", rename_all = "camelCase")]
    InputModeAck {
        mode: VoiceInputMode,
        accepted: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename = "turn.started", rename_all = "camelCase")]
    TurnStarted { turn_id: String },
    #[serde(rename = "transcript.partial", rename_all = "camelCase")]
    TranscriptPartial {
        turn_id: String,
        text: String,
        is_final: bool,
    },
    #[serde(rename = "transcript.final", rename_all = "camelCase")]
    TranscriptFinal {
        turn_id: String,
        text: String,
        is_final: bool,
    },
    #[serde(rename = "reply.message", rename_all = "camelCase")]
    ReplyMessage {
        turn_id: String,
        message_id: String,
        text: String,
        generation: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        speaker_bot_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        replaces: Option<String>,
    },
    #[serde(rename = "audio.started", rename_all = "camelCase")]
    AudioStarted {
        turn_id: String,
        generation: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        speaker_bot_id: Option<String>,
    },
    #[serde(rename = "audio.stopped", rename_all = "camelCase")]
    AudioStopped {
        generation: u32,
        reason: AudioStopReason,
    },
    #[serde(rename = "output.hold", rename_all = "camelCase")]
    OutputHold { generation: u32, turn_id: String },
    #[serde(rename = "output.resume", rename_all = "camelCase")]
    OutputResume { generation: u32, turn_id: String },
    #[serde(rename = "barge_in", rename_all = "camelCase")]
    BargeIn { turn_id: String, generation: u32 },
    #[serde(rename = "model.status", rename_all = "camelCase")]
    ModelStatus {
        stage: VoiceModelStage,
        status: VoiceModelStatusKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        model_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    #[serde(rename = "screen_control.state", rename_all = "camelCase")]
    ScreenControlState {
        enabled: bool,
        state: ScreenControlStateKind,
        #[serde(skip_serializing_if = "Option::is_none")]
        machine_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason_code: Option<String>,
    },
    #[serde(rename = "voice.background_task", rename_all = "camelCase")]
    VoiceBackgroundTask {
        task_id: String,
        status: VoiceBackgroundTaskStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    #[serde(rename = "turn.completed", rename_all = "camelCase")]
    TurnCompleted {
        turn_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        user_message_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
        assistant_message_ids: Vec<String>,
        status: String,
    },
    #[serde(rename = "error", rename_all = "camelCase")]
    Error {
        code: String,
        message: String,
        retryable: bool,
    },
    #[serde(rename = "ended", rename_all = "camelCase")]
    Ended { reason: String },
    #[serde(rename = "pong")]
    Pong,
}

/// Request body for `POST /api/v0/voice/sessions`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateVoiceSessionRequest {
    pub bot_id: Uuid,
    pub channel_id: Uuid,
    pub client_platform: String,
    pub client_instance_id: String,
    #[serde(default)]
    pub time_zone: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub participant_bot_ids: Option<Vec<Uuid>>,
}

/// Route summary embedded in `VoiceSessionTicketView` and `voice_sessions.provider_metadata`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceRouteSummary {
    pub stt_kind: VoiceProviderKind,
    pub stt_model: String,
    pub tts_kind: VoiceProviderKind,
    pub tts_model: String,
    pub data_location: VoiceDataLocation,
    pub engine: String,
}

/// Response body for `POST /api/v0/voice/sessions` and `POST /api/v0/voice/sessions/:id/tickets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSessionTicketView {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub channel_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub participant_bot_ids: Option<Vec<Uuid>>,
    pub provider: String,
    pub status: VoiceSessionStatus,
    pub expires_at: DateTime<Utc>,
    pub input: VoiceAudioConfig,
    pub output: VoiceAudioConfig,
    pub limits: VoiceSessionLimits,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route_summary: Option<VoiceRouteSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<VoiceCapabilitiesView>,
    pub path: String,
    pub protocols: Vec<String>,
}

/// Interaction settings stored inside `system_settings(namespace = 'voice')`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceInteractionConfig {
    #[serde(default = "default_end_silence_ms")]
    pub end_silence_ms: u32,
    #[serde(default)]
    pub vad: VoiceVadKind,
    #[serde(default = "default_true")]
    pub allow_interrupt: bool,
    #[serde(default = "default_true")]
    pub recover_noise: bool,
}

fn default_end_silence_ms() -> u32 {
    650
}

fn default_true() -> bool {
    true
}

impl Default for VoiceInteractionConfig {
    fn default() -> Self {
        Self {
            end_silence_ms: 650,
            vad: VoiceVadKind::Energy,
            allow_interrupt: true,
            recover_noise: true,
        }
    }
}

/// Independent stage route configuration (STT or TTS).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStageRouteConfig {
    pub kind: VoiceProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
}

/// Independent STT/TTS routing block stored inside `system_settings(namespace = 'voice')`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceRoutingConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcribe_notes: Option<bool>,
    #[serde(default)]
    pub local_only: bool,
    #[serde(default)]
    pub retention: VoiceRetentionPolicy,
    pub stt: VoiceStageRouteConfig,
    pub tts: VoiceStageRouteConfig,
}

/// Effective stage availability report returned in `GET /api/v0/server-settings/voice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStageEffectiveRoute {
    pub kind: VoiceProviderKind,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub data_location: VoiceDataLocation,
}

/// Combined read-only effective route report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceEffectiveRoute {
    pub available: bool,
    #[serde(default)]
    pub local_only: bool,
    pub stt: VoiceStageEffectiveRoute,
    pub tts: VoiceStageEffectiveRoute,
    pub data_location: VoiceDataLocation,
}

/// Voice capability flags reported to clients in `GET /api/v0/server-settings/voice`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCapabilitiesView {
    pub realtime_voice: bool,
    pub screen_control: bool,
    #[serde(default)]
    pub voice_transcription: bool,
    pub managed_models: bool,
    pub push_to_talk: bool,
    pub pause_output: bool,
    pub split_speech: bool,
    pub effective_engine: String,
}

/// Pure deterministic engine negotiation matrix (`Spec 009` §2.3.4 / `FP-070`).
///
/// Returns `(engine_name, screen_control_enabled)` for personal `bot_dm` sessions.
pub fn resolve_effective_realtime_engine(
    mode: RealtimeVoiceMode,
    is_enterprise: bool,
    is_group: bool,
    local_only: bool,
    has_gemini_api_key: bool,
    stream_infer_available: bool,
    effective_stt_tts_available: bool,
) -> (&'static str, bool) {
    if is_enterprise || is_group {
        return ("classic", false);
    }
    let live_ready = !local_only && has_gemini_api_key;
    let cascaded_ready = stream_infer_available && effective_stt_tts_available;
    match mode {
        RealtimeVoiceMode::Classic => ("classic", false),
        RealtimeVoiceMode::Live => {
            if live_ready {
                ("gemini_live", true)
            } else {
                ("classic", false)
            }
        }
        RealtimeVoiceMode::Cascaded => {
            if cascaded_ready {
                ("cascaded", true)
            } else {
                ("classic", false)
            }
        }
        RealtimeVoiceMode::Auto => {
            if live_ready {
                ("gemini_live", true)
            } else if cascaded_ready {
                ("cascaded", true)
            } else {
                ("classic", false)
            }
        }
    }
}

/// Disk status of a managed `voice-local` catalog model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceLocalModelDiskStatus {
    NotInstalled,
    Downloading,
    Verifying,
    Installed,
    Failed,
}

/// Memory status of a managed `voice-local` catalog model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceLocalModelMemoryStatus {
    Unloaded,
    Loading,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceLocalModelAction {
    Download,
    Cancel,
    Warm,
    Unload,
}

impl VoiceLocalModelAction {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Download => "download",
            Self::Cancel => "cancel",
            Self::Warm => "warm",
            Self::Unload => "unload",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceLocalModelView {
    pub id: String,
    pub stage: String,
    pub display_name: String,
    pub disk_status: VoiceLocalModelDiskStatus,
    pub memory_status: VoiceLocalModelMemoryStatus,
    pub size_bytes: u64,
    pub downloaded_bytes: u64,
    pub active_leases: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Privacy-whitelisted structured metadata for voice observability logs (`Requirement 5.3`).
/// Strictly forbids audio bytes, transcript text, speech text, image base64, password values, or secrets.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceLogMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stt_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tts_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
}
