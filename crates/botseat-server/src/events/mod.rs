//! Commit-ordered incremental event stream (SSE & Long-Poll), dual-path wakeup hub,
//! and retention pruning (`FP-020`).

pub mod prune;
pub mod stream;
pub mod wakeup;

pub use wakeup::EventWakeupHub;
