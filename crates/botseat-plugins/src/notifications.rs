//! Outbound plugin notification subscriptions, plain-text rendering, and retry backoff (`FP-074`, Req 8.2).

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Standard Chinese footer appended to all outbound notifications.
pub const NOTIFICATION_FOOTER: &str = "请打开 BotSeat 处理";
/// Notification retry expiration horizon (24 hours).
pub const NOTIFICATION_MAX_AGE_SECS: i64 = 24 * 60 * 60;
/// Base backoff seconds (5s) and cap (300s).
pub const NOTIFICATION_BASE_BACKOFF_SECS: u64 = 5;
pub const NOTIFICATION_MAX_BACKOFF_SECS: u64 = 300;
/// Low-priority merge window (60 seconds).
pub const NOTIFICATION_MERGE_WINDOW_SECS: i64 = 60;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum NotificationCategory {
    Action,
    Result,
    Todo,
    Message,
    Test,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BotMessageNotifyLevel {
    FinalOnly,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NotificationSubscriptionConfig {
    pub enabled: bool,
    pub categories: BTreeSet<NotificationCategory>,
    pub message_level: BotMessageNotifyLevel,
    #[serde(default)]
    pub last_success_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_error: Option<String>,
}

impl Default for NotificationSubscriptionConfig {
    fn default() -> Self {
        let mut categories = BTreeSet::new();
        categories.insert(NotificationCategory::Action);
        categories.insert(NotificationCategory::Result);
        Self {
            enabled: false,
            categories,
            message_level: BotMessageNotifyLevel::FinalOnly,
            last_success_at: None,
            last_error: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginNotificationDeliveryInput {
    pub delivery_id: Uuid,
    pub category: NotificationCategory,
    pub title: String,
    pub body: String,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PluginNotificationDeliveryOutcome {
    pub sent: bool,
    pub retryable: bool,
    #[serde(default)]
    pub retry_after_seconds: Option<u64>,
    #[serde(default)]
    pub error: Option<String>,
}

/// Render a plain-text notification preserving the title and trailing `NOTIFICATION_FOOTER`,
/// truncating middle body text cleanly to fit `max_chars`.
pub fn render_plain_notification(title: &str, body: &str, max_chars: usize) -> (String, String) {
    let clean_title: String = title
        .replace(['\r', '\n'], " ")
        .trim()
        .chars()
        .take(120)
        .collect();
    let clean_body = body.trim();
    let footer = NOTIFICATION_FOOTER;

    let full_body = if clean_body.is_empty() {
        footer.to_owned()
    } else if clean_body.ends_with(footer) {
        clean_body.to_owned()
    } else {
        format!("{clean_body}\n{footer}")
    };

    let budget = max_chars.max(clean_title.chars().count() + footer.chars().count() + 8);
    let combined_len = clean_title.chars().count() + 1 + full_body.chars().count();
    if combined_len <= budget {
        return (clean_title, full_body);
    }

    let allowed_body_prefix = budget
        .saturating_sub(clean_title.chars().count())
        .saturating_sub(footer.chars().count())
        .saturating_sub(6);
    let truncated_prefix: String = clean_body.chars().take(allowed_body_prefix).collect();
    let final_body = if truncated_prefix.is_empty() {
        footer.to_owned()
    } else {
        format!("{truncated_prefix}...\n{footer}")
    };
    (clean_title, final_body)
}

/// Compute next retry delay (5s -> 300s cap, respecting `retry_after_seconds`) or `None` if expired past 24h.
pub fn compute_notification_retry_at(
    created_at: DateTime<Utc>,
    now: DateTime<Utc>,
    attempts: u32,
    retry_after_seconds: Option<u64>,
) -> Option<DateTime<Utc>> {
    if now.signed_duration_since(created_at).num_seconds() >= NOTIFICATION_MAX_AGE_SECS {
        return None;
    }
    let exp_backoff = NOTIFICATION_BASE_BACKOFF_SECS
        .saturating_mul(1u64 << attempts.min(6))
        .min(NOTIFICATION_MAX_BACKOFF_SECS);
    let delay = retry_after_seconds
        .map(|s| s.clamp(1, NOTIFICATION_MAX_BACKOFF_SECS))
        .unwrap_or(exp_backoff);
    let next_at = now + Duration::seconds(delay as i64);
    if next_at.signed_duration_since(created_at).num_seconds() > NOTIFICATION_MAX_AGE_SECS {
        return None;
    }
    Some(next_at)
}

/// Compute exponential backoff for event poller / external messaging (2s base, 60s cap).
pub fn compute_poller_backoff_secs(consecutive_failures: u32) -> u64 {
    2u64.saturating_mul(1u64 << consecutive_failures.min(5))
        .min(60)
}
