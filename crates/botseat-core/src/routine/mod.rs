//! Pure Routine scheduling rules (5-field POSIX Cron, ≥5 min spacing, interval ≥300s)
//! and constant-time HMAC-SHA256 / Bearer token verification (`FP-036`).

pub mod schedule;

pub use schedule::{
    CronSchedule, MAX_CRON_SCHEDULES, MIN_INTERVAL_SECONDS, MIN_SCHEDULE_GAP_SECONDS,
    compute_next_cron_naive, constant_time_eq_bytes, hmac_sha256_bytes, hmac_sha256_hex,
    validate_cron_schedules, validate_interval_seconds, verify_webhook_hmac_sha256,
};
