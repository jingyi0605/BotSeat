//! Worker-side `NativeAgentLoop` (`FP-048`, migrated from `botseat-computer` per 2026-12-22 revision).
//!
//! Keeps ALL LLM API keys and OAuth tokens strictly inside `botseat-worker` / `botseat-daemon`,
//! driving sandboxes solely through `SandboxExecutionDriver` and persisting portable workspaces
//! via `AgentHomeStore`.

pub mod loop_runner;

pub use loop_runner::{
    AgentTurnConfig, AgentTurnMessage, AgentTurnOutcome, CALL_TOOL_NAME, CustomToolHandler,
    DISCOVER_TOOLS_NAME, DynamicToolCatalog, FIND_TOOLS_NAME, ModelToolCall, ModelTurnInput,
    ModelTurnOutput, ModelTurnProvider, NativeAgentLoop, StepBoundaryAction, StepBoundaryHook,
    ToolDescriptor, ToolExecutionOutput, VoiceToolNarratorHook, WebSearchProvider,
    read_sandbox_binary_file,
};
