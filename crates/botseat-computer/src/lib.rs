//! BotSeat virtual computer sandbox execution plane (`8790` HTTP control plane,
//! pure Rust PID 1 `botseat-box-init`, `botseat-installs`, PTY shells, pure Rust Excel,
//! native WebSocket CDP browser, atomic screen control, nftables/tunnel, storage sync,
//! and controlled `AcpRuntimeAdapter`).
//!
//! Per 2026-12-22 architecture revision:
//! - `NativeAgentLoop` and all LLM API keys / OAuth tokens live strictly in `botseat-worker`.
//! - `botseat-computer` is a pure sandbox execution plane with zero LLM secrets inside.

pub mod box_clock;
pub mod browser;
pub mod browser_tunnel;
pub mod dingtalk;
pub mod display_settings;
pub mod infer_stream;
pub mod init;
pub mod installs;
pub mod lifecycle;
pub mod network;
pub mod paths;
pub mod routes;
pub mod runtime;
pub mod screen;
pub mod storage;
pub mod telemetry;
pub mod tools;

pub use botseat_core;
pub use routes::{ComputerAppState, build_computer_router};
