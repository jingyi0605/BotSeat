//! Spec 009: Realtime voice (`botseat-voice.v1`), multi-provider STT/TTS, `voice-local`,
//! multi-bot group voice streaming, and dual-brain cascaded screen control (`FP-067` .. `FP-070`).

pub mod brain;
pub mod cascaded_brain;
pub mod check;
pub mod connection;
pub mod coordinator;
pub mod digest;
pub mod enterprise_gateway;
pub mod gemini_live_session;
pub mod host_bridge_adapter;
pub mod live_screen;
pub mod local_client;
pub mod local_runtime;
pub mod media_queue;
pub mod opus;
pub mod routes;
pub mod service;
pub mod settings;
pub mod silero_vad;
pub mod turn_controller;

pub use routes::mount_voice_routes;
pub use service::{VoiceRuntimeOverrides, VoiceService};
