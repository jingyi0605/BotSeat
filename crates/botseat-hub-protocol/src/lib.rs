//! Canonical, zero-IO wire protocol shared between BotSeat (`botseat-rs`) employee
//! instances and BotSeat Hub (`botseat-hub`).
//!
//! Strictly single-prefix (`BOTSEAT_*` / `x-botseat-hub-*` / `x-botseat-*` / `x-hub-*`).
//! Zero legacy `OUTCOMEGO_*` compatibility and zero IO / async / database dependencies.

pub mod branding;
pub mod capabilities;
pub mod collab;
pub mod errors;
pub mod handover;
pub mod headers;
pub mod model_gateway;
pub mod paths;
pub mod policy;
pub mod project;
pub mod proxy_auth;
