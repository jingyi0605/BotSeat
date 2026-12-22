//! Provider-agnostic external messaging wire protocol, validation, Exchange media filename guard,
//! and 24h reply-window renewal reply classification (`FP-074`, Requirement 6).

use std::sync::LazyLock;

use botseat_core::CoreError;
use chrono::{DateTime, Utc};
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Maximum text length for inbound/outbound external messages.
pub const MAX_EXTERNAL_TEXT_CHARS: usize = 20_000;
/// Maximum inbound batch size per poll.
pub const MAX_EXTERNAL_INBOUND_BATCH: usize = 20;
/// Maximum long-poll wait duration in milliseconds.
pub const MAX_EXTERNAL_LONG_POLL_WAIT_MS: u64 = 25_000;
/// Maximum media items per inbound message.
pub const MAX_EXTERNAL_MEDIA_ITEMS: usize = 100;
/// Maximum retry attempts before moving an inbound message to dead-letter.
pub const MAX_EXTERNAL_INBOUND_RETRIES: u32 = 20;
/// Maximum age (seconds) before moving a failing inbound message to dead-letter (30 minutes).
pub const MAX_EXTERNAL_INBOUND_RETRY_SECS: i64 = 30 * 60;
/// Renewal reply recognition window after a reminder (36 hours).
pub const RENEWAL_REPLY_WINDOW_HOURS: i64 = 36;
/// Daily reminder grace window (6 hours).
pub const REMINDER_GRACE_WINDOW_HOURS: i64 = 6;

static EXCHANGE_FILENAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$").unwrap());
static HH_MM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[01]\d|2[0-3]):[0-5]\d$").unwrap());
static HEX_64_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-fA-F]{64}$").unwrap());

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExternalPeer {
    pub id: String,
    #[serde(rename = "type")]
    pub peer_type: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExternalSender {
    pub id: String,
    pub is_account_owner: bool,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExternalInboundMedia {
    pub exchange_name: String,
    pub byte_size: u64,
    pub sha256: String,
    pub mime_type: String,
    #[serde(default)]
    pub original_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MediaFailure {
    pub kind: String,
    pub reason: String,
    #[serde(default)]
    pub original_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExternalMessageEnvelope {
    pub ack_cursor: String,
    pub provider_message_id: String,
    pub peer: ExternalPeer,
    pub sender: ExternalSender,
    pub text: String,
    pub occurred_at: DateTime<Utc>,
    #[serde(default)]
    pub media: Vec<ExternalInboundMedia>,
    #[serde(default)]
    pub media_failures: Vec<MediaFailure>,
}

/// Validate an inbound external message envelope against all Spec 010 Requirement 6 rules.
/// Returns `Ok(clamped_occurred_at)` or a permanent rejection error.
pub fn validate_inbound_envelope(
    env: &ExternalMessageEnvelope,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, CoreError> {
    if env.ack_cursor.is_empty() || env.ack_cursor.len() > 2048 {
        return Err(CoreError::validation(
            "invalid_ack_cursor",
            "ackCursor must be 1..=2048 characters",
        ));
    }
    if env.provider_message_id.is_empty() || env.provider_message_id.len() > 256 {
        return Err(CoreError::validation(
            "invalid_provider_message_id",
            "providerMessageId must be 1..=256 characters",
        ));
    }
    if env.peer.peer_type != "direct" {
        return Err(CoreError::forbidden(
            "external_peer_type_unsupported",
            format!(
                "Only direct external conversations are supported; got '{}'",
                env.peer.peer_type
            ),
        ));
    }
    if !env.sender.is_account_owner {
        return Err(CoreError::forbidden(
            "external_sender_not_allowed",
            "External messaging strictly enforces owner_only admission",
        ));
    }
    if env.text.chars().count() > MAX_EXTERNAL_TEXT_CHARS {
        return Err(CoreError::validation(
            "external_message_too_long",
            format!("External message text exceeds {MAX_EXTERNAL_TEXT_CHARS} characters"),
        ));
    }
    if env.media.len() > MAX_EXTERNAL_MEDIA_ITEMS
        || env.media_failures.len() > MAX_EXTERNAL_MEDIA_ITEMS
    {
        return Err(CoreError::validation(
            "external_media_limit_exceeded",
            format!("External message media exceeds {MAX_EXTERNAL_MEDIA_ITEMS} items"),
        ));
    }
    for m in &env.media {
        validate_exchange_filename(&m.exchange_name)?;
        if !HEX_64_RE.is_match(&m.sha256) {
            return Err(CoreError::validation(
                "invalid_media_sha256",
                format!("Media '{}' sha256 must be 64 hex chars", m.exchange_name),
            ));
        }
    }

    let clamped = if env.occurred_at > now {
        now
    } else {
        env.occurred_at
    };
    Ok(clamped)
}

/// Validate a controlled Exchange filename (strict regex, rejects traversal & slashes).
pub fn validate_exchange_filename(name: &str) -> Result<(), CoreError> {
    if !EXCHANGE_FILENAME_RE.is_match(name) || name.contains("..") {
        return Err(CoreError::validation(
            "unsafe_exchange_filename",
            format!("Invalid Exchange media filename '{name}'"),
        ));
    }
    Ok(())
}

/// Compute a deterministic SHA-256 content hash for an inbound message envelope for idempotency conflict detection.
pub fn compute_inbound_content_hash(env: &ExternalMessageEnvelope) -> String {
    let mut hasher = Sha256::new();
    hasher.update(env.peer.id.as_bytes());
    hasher.update(b"\0");
    hasher.update(env.sender.id.as_bytes());
    hasher.update(b"\0");
    hasher.update(env.text.as_bytes());
    for m in &env.media {
        hasher.update(b"\0m:");
        hasher.update(m.sha256.to_ascii_lowercase().as_bytes());
    }
    hex::encode(hasher.finalize())
}

/// Validate `HH:MM` daily reminder time format.
pub fn validate_reminder_time(hh_mm: &str) -> Result<(u32, u32), CoreError> {
    let trimmed = hh_mm.trim();
    if !HH_MM_RE.is_match(trimmed) {
        return Err(CoreError::validation(
            "external_reminder_time_invalid",
            format!("Reminder time '{trimmed}' must match HH:MM (00:00..23:59)"),
        ));
    }
    let (h, m) = trimmed.split_once(':').unwrap();
    Ok((h.parse().unwrap_or(0), m.parse().unwrap_or(0)))
}

/// Returns true if an inbound message received within 36 hours of a window reminder is a short
/// renewal acknowledgement (e.g. `1`, `好`, `ok`, `收到`, short bracket emoji like `[微笑]`)
/// that should refresh the 24h reply window without waking the Bot.
pub fn is_renewal_reply(
    text: &str,
    has_media: bool,
    window_reminder_sent_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    if has_media {
        return false;
    }
    let Some(sent_at) = window_reminder_sent_at else {
        return false;
    };
    let elapsed = now.signed_duration_since(sent_at);
    if elapsed.num_seconds() < 0 || elapsed.num_hours() > RENEWAL_REPLY_WINDOW_HOURS {
        return false;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 16 {
        return false;
    }

    let lower = trimmed.to_ascii_lowercase();
    const SHORT_ACKS: &[&str] = &[
        "1", "ok", "okay", "k", "yes", "y", "hi", "ping", "pong", "ack", "好", "好的", "行", "嗯",
        "嗯嗯", "收到", "已阅", "在", "在的", "续期", "👍", "👌", "✅", "🙏",
    ];
    if SHORT_ACKS.contains(&lower.as_str()) {
        return true;
    }
    // WeChat-style short bracket emoji like `[微笑]` / `[OK]` / `[强]`
    if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.chars().count() <= 10 {
        return true;
    }
    false
}

/// Format degraded placeholder text when one or more inbound attachments failed download/decryption.
pub fn append_media_failure_placeholders(base_text: &str, failures: &[MediaFailure]) -> String {
    if failures.is_empty() {
        return base_text.to_owned();
    }
    let mut out = base_text.to_owned();
    for f in failures {
        if !out.is_empty() {
            out.push('\n');
        }
        let label = f.original_name.as_deref().unwrap_or(&f.kind);
        out.push_str(&format!("[附件暂不可用: {label} ({})]", f.reason));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn renewal_reply_classifier_matches_short_acks_within_36h() {
        let now = Utc::now();
        let recent = Some(now - Duration::hours(4));
        let old = Some(now - Duration::hours(40));

        assert!(is_renewal_reply("1", false, recent, now));
        assert!(is_renewal_reply("好", false, recent, now));
        assert!(is_renewal_reply("OK", false, recent, now));
        assert!(is_renewal_reply("[微笑]", false, recent, now));
        assert!(!is_renewal_reply("1", true, recent, now));
        assert!(!is_renewal_reply("1", false, old, now));
        assert!(!is_renewal_reply(
            "请帮我查今天的天气和日程",
            false,
            recent,
            now
        ));
    }
}
