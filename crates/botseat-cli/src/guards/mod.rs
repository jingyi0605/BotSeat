//! Security and operational guards: enterprise fail-closed model guard,
//! process-liveness-aware directory lock (`update.lock`), and engine recovery blocker.

pub mod enterprise;
pub mod lock;
