//! Pure zero-IO realtime voice domain contracts, 18-byte binary Opus framing,
//! VAD state machines, group voice routing, cascaded screen-control stream parser,
//! seed context builder, and instant voice commands (`Spec 009`, `FP-067` .. `FP-070`).

pub mod cascaded_parser;
pub mod frame;
pub mod group_routing;
pub mod infer_stream;
pub mod instant_commands;
pub mod preroll;
pub mod protocol;
pub mod seed_context;
pub mod text;
pub mod vad;

pub use cascaded_parser::{
    CascadedAction, CascadedParseEvent, CascadedStreamParser, DEFAULT_ALLOWED_VOICE_TOOLS,
};
pub use frame::{
    VOICE_CHANNELS, VOICE_FRAME_HEADER_BYTES, VOICE_FRAME_MAGIC, VOICE_FRAME_MS,
    VOICE_INPUT_QUEUE_MAX_FRAMES, VOICE_INPUT_SAMPLE_RATE, VOICE_MAX_CONCURRENT_SESSIONS,
    VOICE_MAX_FINALIZING_TURNS, VOICE_MAX_FRAME_BYTES, VOICE_MAX_OPUS_PACKET_BYTES,
    VOICE_MAX_SESSION_MS, VOICE_MAX_TURN_MS, VOICE_OUTPUT_SAMPLE_RATE, VOICE_PLAYBACK_ACK_STALL_MS,
    VOICE_PLAYBACK_LEAD_MS, VOICE_PLAYBACK_MAX_BUFFER_MS, VOICE_PROTOCOL_VERSION,
    VOICE_STT_SAMPLE_RATE, VOICE_SUBPROTOCOL, VOICE_TICKET_PREFIX, VoiceFrame, VoiceFrameError,
    VoiceFrameKind,
};
pub use group_routing::{
    MAX_GROUP_VOICE_PARTICIPANTS, VoiceParticipant, is_addressed_turn,
    resolve_coordinated_voice_responders, resolve_relay_responders, resolve_voice_responders,
};
pub use infer_stream::{
    ComputerStreamInferenceEvent, ComputerStreamInferenceRequest, STREAM_INFER_DEFAULT_MAX_TOKENS,
    STREAM_INFER_DEFAULT_TIMEOUT_MS, STREAM_INFER_MAX_IMAGE_BASE64_LEN, STREAM_INFER_MAX_IMAGES,
    STREAM_INFER_MAX_INSTRUCTIONS_CHARS, STREAM_INFER_MAX_MESSAGES, STREAM_INFER_MAX_TOKENS,
    STREAM_INFER_MAX_TOTAL_TEXT_CHARS, STREAM_INFER_MIN_TOKENS, StreamInferenceImage,
    StreamInferenceMessage, StreamInferenceUsage, VOICE_DIGEST_FORBIDDEN_TOOLS,
    VOICE_DIGEST_SILENT_SOURCE, VoiceDigestIsolationPolicy, apply_voice_digest_isolation,
};
pub use instant_commands::{
    InstantScreenCommand, InstantScreenKey, ScrollDirection, emergency_stop_debounce_ms,
    match_emergency_stop_phrase, parse_instant_screen_command,
};
pub use preroll::{DEFAULT_PREROLL_MS, PcmPreroll};
pub use protocol::{
    AudioStopReason, CreateVoiceSessionRequest, RealtimeVoiceMode, ScreenControlStateKind,
    VOICE_CANDIDATE_HOLD_MAX_MS, VOICE_LOCAL_CATALOG_VERSION, VoiceAudioConfig,
    VoiceBackgroundTaskStatus, VoiceCapabilitiesView, VoiceClientEnvelope, VoiceClientPayload,
    VoiceDataLocation, VoiceEffectiveRoute, VoiceFeature, VoiceInputMode, VoiceInteractionConfig,
    VoiceLocalModelAction, VoiceLocalModelDiskStatus, VoiceLocalModelMemoryStatus,
    VoiceLocalModelView, VoiceLogMeta, VoiceModelStage, VoiceModelStatusKind, VoiceProviderKind,
    VoiceRetentionPolicy, VoiceRouteSummary, VoiceRoutingConfig, VoiceServerEnvelope,
    VoiceServerPayload, VoiceSessionLimits, VoiceSessionTicketView, VoiceStageEffectiveRoute,
    VoiceStageRouteConfig, VoiceVadKind, intersect_features, resolve_effective_realtime_engine,
    voice_turn_client_id,
};
pub use seed_context::{
    LIVE_VOICE_MAX_HISTORY_CHARS, LIVE_VOICE_MAX_HISTORY_TURNS, LIVE_VOICE_MAX_MESSAGE_CHARS,
    LIVE_VOICE_MAX_SYSTEM_CHARS, LiveVoiceSeedContext, LiveVoiceSeedInput, LiveVoiceSeedMessage,
    build_live_voice_seed_context,
};
pub use text::{
    GEMINI_VOICE_NAMES, MANAGED_KOKORO_VOICES, is_meaningful_transcript, is_social_utterance,
    opening_language, pick_greeting, pick_opening, pick_opening_with_seed,
    resolve_voice_for_tts_route, split_tts_sentences, strip_voice_mentions, summarize_for_speech,
    unspoken_remainder,
};
pub use vad::{
    DEFAULT_END_SILENCE_MS, ENERGY_VAD_DEFAULT_RMS_THRESHOLD, ENERGY_VAD_START_SPEECH_MS,
    ENERGY_VAD_SYLLABLE_GAP_MS, EnergyVad, EnergyVadConfig, MAX_END_SILENCE_MS, MIN_END_SILENCE_MS,
    SILERO_VAD_DEFAULT_THRESHOLD, SILERO_VAD_START_WINDOWS, SILERO_VAD_WINDOW_SAMPLES,
    SileroVadConfig, SileroVadStateMachine, VadEndReason, VadEvent, calculate_pcm16_rms,
};
