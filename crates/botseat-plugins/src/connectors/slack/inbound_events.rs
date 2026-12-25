//! Persistent, secret-free inbound event outbox for `botseat-connector slack-stealth`
//! (`Spec 010.8`, mirroring Spec 010.5's `WhatsAppInboundEvents` guarantees).
//!
//! Guarantees:
//! - Monotonic `u64` sequence cursor (`lastSeq`) persisted atomically (`0600`) in
//!   `<state_dir>/inbound-events.json` (zero credentials, zero binary media)
//! - Deterministic `eventId` deduplication (`SHA-256(JSON.stringify([teamId, channelId, ts]))`)
//! - 24-hour retention window & 5,000-entry hard cap
//! - Immediate `tokio::sync::Notify` wakeup for blocking `slack_poll_events(cursor, waitSeconds)`
//!   on BOTH new message arrival AND immediate `session_expired` notification.

use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use botseat_core::{CoreError, sha256_hex};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::redactor::redact_text;

pub const MAX_QUEUE_ENTRIES: usize = 5_000;
pub const RETENTION_MS: i64 = 24 * 60 * 60 * 1_000;
pub const MAX_POLL_BATCH: usize = 50;
pub const MAX_TEXT_CHARS: usize = 2_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlackIncomingEvent {
    pub id: String,
    pub event_type: String,
    pub resource_id: String,
    pub channel: String,
    pub actor: Option<String>,
    pub message_id: String,
    pub text: String,
    pub occurred_at: String,
    pub received_at: String,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueEntry {
    seq: u64,
    event_id: String,
    received_ms: i64,
    body: SlackIncomingEvent,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedOutbox {
    last_seq: u64,
    entries: VecDeque<QueueEntry>,
}

struct OutboxState {
    last_seq: u64,
    entries: VecDeque<QueueEntry>,
    session_expired_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlackPollResponse {
    pub events: Vec<SlackIncomingEvent>,
    pub cursor: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_expired: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// Deterministic event ID `SHA-256(JSON.stringify([team_id, channel_id, ts]))`.
pub fn slack_message_event_id(team_id: &str, channel_id: &str, ts: &str) -> String {
    let encoded = serde_json::to_string(&json!([team_id, channel_id, ts]))
        .unwrap_or_else(|_| format!("{team_id}:{channel_id}:{ts}"));
    sha256_hex(encoded.as_bytes())
}

pub struct SlackInboundEvents {
    file_path: PathBuf,
    state: Mutex<OutboxState>,
    notify: Notify,
}

impl SlackInboundEvents {
    pub fn open(state_dir: &Path) -> Result<Self, CoreError> {
        fs::create_dir_all(state_dir)
            .map_err(|e| CoreError::unavailable("slack_state_dir_error", e.to_string()))?;
        let file_path = state_dir.join("inbound-events.json");
        let persisted = fs::read_to_string(&file_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<PersistedOutbox>(&raw).ok())
            .unwrap_or_default();
        Ok(Self {
            file_path,
            state: Mutex::new(OutboxState {
                last_seq: persisted.last_seq,
                entries: persisted.entries,
                session_expired_reason: None,
            }),
            notify: Notify::new(),
        })
    }

    /// Persist a new incoming Slack message event (deduplicated & secret-redacted) and wake waiters.
    pub fn push(&self, mut event: SlackIncomingEvent, known_secrets: &[&str]) -> bool {
        let now_ms = Utc::now().timestamp_millis();
        event.text = redact_text(&truncate_chars(&event.text, MAX_TEXT_CHARS), known_secrets);
        let mut guard = self.state.lock().expect("slack outbox lock");
        prune_expired(&mut guard.entries, now_ms);
        if guard.entries.iter().any(|e| e.event_id == event.id) {
            return false;
        }
        guard.last_seq = guard.last_seq.saturating_add(1);
        let seq = guard.last_seq;
        guard.entries.push_back(QueueEntry {
            seq,
            event_id: event.id.clone(),
            received_ms: now_ms,
            body: event,
        });
        while guard.entries.len() > MAX_QUEUE_ENTRIES {
            guard.entries.pop_front();
        }
        let _ = persist_outbox(&self.file_path, guard.last_seq, &guard.entries);
        drop(guard);
        self.notify.notify_waiters();
        true
    }

    /// Signal session expiry so any blocked `poll()` returns immediately with `sessionExpired: true`.
    pub fn mark_session_expired(&self, reason: impl Into<String>) {
        let mut guard = self.state.lock().expect("slack outbox lock");
        guard.session_expired_reason = Some(reason.into());
        drop(guard);
        self.notify.notify_waiters();
    }

    pub fn session_expired_reason(&self) -> Option<String> {
        self.state
            .lock()
            .expect("slack outbox lock")
            .session_expired_reason
            .clone()
    }

    /// Acknowledge entries with `seq <= ack_cursor` and return up to 50 newer events,
    /// blocking up to `wait_seconds` (max 20s) when none are ready yet.
    pub async fn poll(&self, ack_cursor: Option<u64>, wait_seconds: u64) -> SlackPollResponse {
        let wait_secs = wait_seconds.min(20);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs);

        loop {
            let notified = self.notify.notified();
            {
                let now_ms = Utc::now().timestamp_millis();
                let mut guard = self.state.lock().expect("slack outbox lock");
                let mut changed = prune_expired(&mut guard.entries, now_ms);
                if let Some(ack) = ack_cursor {
                    let before = guard.entries.len();
                    guard.entries.retain(|e| e.seq > ack);
                    if guard.entries.len() != before {
                        changed = true;
                    }
                }
                if changed {
                    let _ = persist_outbox(&self.file_path, guard.last_seq, &guard.entries);
                }

                if let Some(reason) = guard.session_expired_reason.clone() {
                    return SlackPollResponse {
                        events: Vec::new(),
                        cursor: ack_cursor.unwrap_or(guard.last_seq),
                        session_expired: Some(true),
                        error_code: Some(reason),
                    };
                }

                let min_seq = ack_cursor.unwrap_or(0);
                let mut batch = Vec::new();
                let mut next_cursor = ack_cursor.unwrap_or(guard.last_seq);
                for entry in &guard.entries {
                    if entry.seq > min_seq {
                        batch.push(entry.body.clone());
                        next_cursor = entry.seq;
                        if batch.len() >= MAX_POLL_BATCH {
                            break;
                        }
                    }
                }
                if !batch.is_empty() || wait_secs == 0 || tokio::time::Instant::now() >= deadline {
                    return SlackPollResponse {
                        events: batch,
                        cursor: next_cursor,
                        session_expired: None,
                        error_code: None,
                    };
                }
            }

            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                continue;
            }
            let _ = tokio::time::timeout(remaining, notified).await;
        }
    }
}

fn prune_expired(entries: &mut VecDeque<QueueEntry>, now_ms: i64) -> bool {
    let cutoff = now_ms - RETENTION_MS;
    let before = entries.len();
    entries.retain(|e| e.received_ms >= cutoff);
    entries.len() != before
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars().take(max).collect()
}

fn persist_outbox(
    path: &Path,
    last_seq: u64,
    entries: &VecDeque<QueueEntry>,
) -> Result<(), String> {
    let payload = PersistedOutbox {
        last_seq,
        entries: entries.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&payload).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("tmp-{}", botseat_core::new_uuid_v7().simple()));
    fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn persists_dedupes_redacts_and_wakes_long_poll() {
        let td = tempfile::tempdir().unwrap();
        let outbox = Arc::new(SlackInboundEvents::open(td.path()).unwrap());

        let ev_id = slack_message_event_id("T123", "C123", "1700000001.000100");
        let make_ev = || SlackIncomingEvent {
            id: ev_id.clone(),
            event_type: "message.received".to_owned(),
            resource_id: "C123".to_owned(),
            channel: "C123".to_owned(),
            actor: Some("U999".to_owned()),
            message_id: "1700000001.000100".to_owned(),
            text: "hello xoxc-should-be-redacted-123456".to_owned(),
            occurred_at: Utc::now().to_rfc3339(),
            received_at: Utc::now().to_rfc3339(),
            payload: json!({"channelType": "channel"}),
        };

        // Long-poll wakes immediately on push
        let o2 = Arc::clone(&outbox);
        let poller = tokio::spawn(async move { o2.poll(None, 5).await });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(outbox.push(make_ev(), &["xoxc-should-be-redacted-123456"]));
        // Duplicate eventId ignored
        assert!(!outbox.push(make_ev(), &[]));

        let batch = poller.await.unwrap();
        assert_eq!(batch.events.len(), 1);
        assert_eq!(batch.cursor, 1);
        assert!(!batch.events[0].text.contains("should-be-redacted"));

        // Reopen from disk preserves lastSeq and unacked entry
        let reopened = SlackInboundEvents::open(td.path()).unwrap();
        let raw_file = fs::read_to_string(td.path().join("inbound-events.json")).unwrap();
        assert!(!raw_file.contains("should-be-redacted"));
        let acked = reopened.poll(Some(1), 0).await;
        assert!(acked.events.is_empty());
        assert_eq!(acked.cursor, 1);
    }
}
