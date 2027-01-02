//! `botseat-mobile-ffi` — Shared Rust Core and `flutter_rust_bridge` v2 FFI layer for BotSeat Mobile.

pub mod api;
pub mod auth;
pub mod egress;
pub mod error;
pub mod fingerprint;
pub mod http_client;
pub mod migration;
pub mod outbox;
pub mod runtime;
pub mod space_guard;
pub mod storage;
pub mod sync;
pub mod types;
pub mod vnc;
pub mod voice;

mod frb_generated;
