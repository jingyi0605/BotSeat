//! Pure Routine scheduling rules (5-field POSIX Cron, ≥5 min spacing, interval ≥300s),
//! unified automation event trigger validation/matching, and constant-time HMAC-SHA256 /
//! Bearer token verification (`FP-036`).

pub mod schedule;
pub mod triggers;

pub use schedule::{
    CronSchedule, MAX_CRON_SCHEDULES, MIN_INTERVAL_SECONDS, MIN_SCHEDULE_GAP_SECONDS,
    compute_next_cron_naive, constant_time_eq_bytes, hmac_sha256_bytes, hmac_sha256_hex,
    validate_cron_schedules, validate_interval_seconds, verify_webhook_hmac_sha256,
};
pub use triggers::{
    AutomationEvent, MAX_GROUP_TRIGGERS, email_sender_matches_filter,
    extract_trigger_cron_schedules, is_valid_email_address, is_valid_email_domain_filter,
    matches_automation_event, parse_and_validate_automation_trigger, trigger_contains_webhook,
    trigger_has_event_listener, validate_routine_trigger_config,
};
