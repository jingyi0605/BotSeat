//! Sandbox runtime execution modules (`PTY shells`, `RuntimeRegistry`, `AcpRuntimeAdapter`,
//! `AcpToolBridge`, `VoiceNarrator`, `SendToUserSpeech`).
//!
//! Per 2026-12-22 architecture revision, `NativeAgentLoop` lives in `botseat-worker`;
//! `botseat-computer` executes sandbox primitives and optional controlled `AcpRuntimeAdapter`
//! (with ZERO LLM API keys or OAuth tokens ever entering the sandbox).

pub mod acp_adapter;
pub mod acp_tool_bridge;
pub mod adapter;
pub mod pty_shells;
pub mod voice_narration;
pub mod voice_stream;

pub use acp_adapter::{
    AcpAdapterHealth, AcpRuntimeAdapter, AcpTurnOutput, SCRUBBED_ENV_EXACT, SCRUBBED_ENV_PREFIXES,
    build_scrubbed_acp_env,
};
pub use acp_tool_bridge::{
    AcpToolBridge, AcpToolCallRequest, AcpToolCallResponse, SideEffectRecord,
};
pub use adapter::{AgentRuntimeAdapter, ComputerTurnEvent, ComputerTurnRequest, RuntimeRegistry};
pub use pty_shells::{AwaitShellError, PtyShellManager, QuietRevivalEvent, ShellExecResult};
pub use voice_narration::VoiceNarrator;
pub use voice_stream::SendToUserSpeech;
