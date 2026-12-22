//! Durable background update orchestration, rollback state machine,
//! single-binary CLI self-promotion, and background `UpdateAgent`.

pub mod agent;
pub mod cli_promote;
pub mod durable;
pub mod transaction;
