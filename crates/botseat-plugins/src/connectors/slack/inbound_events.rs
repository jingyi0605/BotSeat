//! Persistent, secret-free inbound event outbox for `botseat-connector slack-stealth`
//! (`Spec 010.8`, mirroring Spec 010.5's `WhatsAppInboundEvents` guarantees).
//!
//! Guarantees:
//! - Monotonic `u64` sequence cursor (`lastSeq`) persisted atomically (`0600`) in compact JSON
//!   at `<state_dir>/inbound-events.json` via `spawn_blocking` (zero blocking disk I/O under
//!   the state mutex, zero credentials, zero binary media)
//! - Deterministic `eventId` deduplication (`SHA-256(JSON.stringify([teamId, channelId, ts]))`)
//!   with a bounded persistent recent-event-id ring (`seenEventIds`, cap 5,000) that survives
//!   cursor acknowledgments (`ack_cursor`) and connector restarts
//! - 24-hour retention window & 5,000-entry hard cap
//! - Immediate `tokio::sync::Notify` wakeup for blocking `slack_poll_events(cursor, waitSeconds)`
//!   on BOTH new message arrival AND immediate `session_expired` notification.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use botseat_core::{CoreError, sha256_hex};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::redactor::redact_text;

pub const MAX_QUEUE_ENTRIES: usize = 5_000;
pub const MAX_SEEN_EVENT_IDS: usize = 5_000;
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
    #[serde(default)]
    seen_event_ids: VecDeque<String>,
}

struct OutboxState {
    last_seq: u64,
    persist_rev: u64,
    entries: VecDeque<QueueEntry>,
    seen_ring: VecDeque<String>,
    seen_set: HashSet<String>,
    session_expired_reason: Option<String>,
}

struct PersistCoordinator {
    file_path: PathBuf,
    slot: Mutex<PersistSlot>,
    idle_notify: Notify,
}

struct PersistSlot {
    latest_scheduled_rev: u64,
    pending: Option<Vec<u8>>,
    in_flight: bool,
}

impl PersistCoordinator {
    fn new(file_path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            file_path,
            slot: Mutex::new(PersistSlot {
                latest_scheduled_rev: 0,
                pending: None,
                in_flight: false,
            }),
            idle_notify: Notify::new(),
        })
    }

    fn schedule(self: &Arc<Self>, rev: u64, bytes: Vec<u8>) {
        let should_spawn = {
            let mut guard = self.slot.lock().expect("persist slot");
            if rev <= guard.latest_scheduled_rev {
                return;
            }
            guard.latest_scheduled_rev = rev;
            guard.pending = Some(bytes);
            if guard.in_flight {
                false
            } else {
                guard.in_flight = true;
                true
            }
        };
        if !should_spawn {
            return;
        }
        let coord = Arc::clone(self);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(move || coord.drain_blocking());
        } else {
            coord.drain_blocking();
        }
    }

    fn drain_blocking(&self) {
        loop {
            let next = {
                let mut guard = self.slot.lock().expect("persist slot");
                match guard.pending.take() {
                    Some(bytes) => bytes,
                    None => {
                        guard.in_flight = false;
                        self.idle_notify.notify_waiters();
                        return;
                    }
                }
            };
            let _ = write_atomic_compact(&self.file_path, &next);
        }
    }

    async fn flush(&self) {
        loop {
            let notified = self.idle_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let guard = self.slot.lock().expect("persist slot");
                if !guard.in_flight && guard.pending.is_none() {
                    return;
                }
            }
            notified.await;
        }
    }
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
    state: Mutex<OutboxState>,
    persist: Arc<PersistCoordinator>,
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

        let mut seen_ring = VecDeque::new();
        let mut seen_set = HashSet::new();
        for id in persisted.seen_event_ids {
            if seen_set.insert(id.clone()) {
                seen_ring.push_back(id);
            }
        }
        for entry in &persisted.entries {
            if seen_set.insert(entry.event_id.clone()) {
                seen_ring.push_back(entry.event_id.clone());
            }
        }
        while seen_ring.len() > MAX_SEEN_EVENT_IDS {
            if let Some(old) = seen_ring.pop_front() {
                seen_set.remove(&old);
            }
        }

        Ok(Self {
            state: Mutex::new(OutboxState {
                last_seq: persisted.last_seq,
                persist_rev: 0,
                entries: persisted.entries,
                seen_ring,
                seen_set,
                session_expired_reason: None,
            }),
            persist: PersistCoordinator::new(file_path),
            notify: Notify::new(),
        })
    }

    /// Persist a new incoming Slack message event (deduplicated across acks & secret-redacted)
    /// and wake waiters without blocking the Tokio runtime thread on disk I/O.
    ///
    /// Schedules the compact snapshot with a monotonic `persist_rev` while holding `self.state`
    /// so an older concurrent `poll()`/`push()` snapshot can NEVER overwrite a newer one.
    pub fn push(&self, mut event: SlackIncomingEvent, known_secrets: &[&str]) -> bool {
        let now_ms = Utc::now().timestamp_millis();
        event.text = redact_text(&truncate_chars(&event.text, MAX_TEXT_CHARS), known_secrets);
        {
            let mut guard = self.state.lock().expect("slack outbox lock");
            prune_expired(&mut guard.entries, now_ms);
            if guard.seen_set.contains(&event.id) {
                return false;
            }
            guard.last_seq = guard.last_seq.saturating_add(1);
            let seq = guard.last_seq;
            guard.seen_set.insert(event.id.clone());
            guard.seen_ring.push_back(event.id.clone());
            while guard.seen_ring.len() > MAX_SEEN_EVENT_IDS {
                if let Some(old) = guard.seen_ring.pop_front() {
                    guard.seen_set.remove(&old);
                }
            }
            guard.entries.push_back(QueueEntry {
                seq,
                event_id: event.id.clone(),
                received_ms: now_ms,
                body: event,
            });
            while guard.entries.len() > MAX_QUEUE_ENTRIES {
                guard.entries.pop_front();
            }
            guard.persist_rev = guard.persist_rev.saturating_add(1);
            let rev = guard.persist_rev;
            if let Ok(bytes) = serialize_compact_snapshot(&guard) {
                self.persist.schedule(rev, bytes);
            }
        }
        self.notify.notify_waiters();
        true
    }

    /// Wait until any scheduled background persistence write has flushed to disk.
    pub async fn flush(&self) {
        self.persist.flush().await;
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

    /// Acknowledge entries with `seq <= ack_cursor` (retaining their IDs in the bounded recent
    /// dedupe ring) and return up to 50 newer events, blocking up to `wait_seconds` (max 20s).
    pub async fn poll(&self, ack_cursor: Option<u64>, wait_seconds: u64) -> SlackPollResponse {
        let wait_secs = wait_seconds.min(20);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs);

        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let ready_resp: Option<SlackPollResponse> = {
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
                    guard.persist_rev = guard.persist_rev.saturating_add(1);
                    let rev = guard.persist_rev;
                    if let Ok(bytes) = serialize_compact_snapshot(&guard) {
                        self.persist.schedule(rev, bytes);
                    }
                }

                if let Some(reason) = guard.session_expired_reason.clone() {
                    Some(SlackPollResponse {
                        events: Vec::new(),
                        cursor: ack_cursor.unwrap_or(guard.last_seq),
                        session_expired: Some(true),
                        error_code: Some(reason),
                    })
                } else {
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
                    if !batch.is_empty()
                        || wait_secs == 0
                        || tokio::time::Instant::now() >= deadline
                    {
                        Some(SlackPollResponse {
                            events: batch,
                            cursor: next_cursor,
                            session_expired: None,
                            error_code: None,
                        })
                    } else {
                        None
                    }
                }
            };

            if let Some(resp) = ready_resp {
                self.persist.flush().await;
                return resp;
            }

            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                continue;
            }
            let _ = tokio::time::timeout(remaining, notified).await;
        }
    }
}

fn serialize_compact_snapshot(state: &OutboxState) -> Result<Vec<u8>, String> {
    let payload = PersistedOutbox {
        last_seq: state.last_seq,
        entries: state.entries.clone(),
        seen_event_ids: state.seen_ring.clone(),
    };
    serde_json::to_vec(&payload).map_err(|e| e.to_string())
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

fn write_atomic_compact(path: &Path, bytes: &[u8]) -> Result<(), String> {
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
    async fn persists_compact_dedupes_across_acks_redacts_and_wakes_long_poll() {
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
        // Duplicate eventId ignored before ack
        assert!(!outbox.push(make_ev(), &[]));

        let batch = poller.await.unwrap();
        assert_eq!(batch.events.len(), 1);
        assert_eq!(batch.cursor, 1);
        assert!(!batch.events[0].text.contains("should-be-redacted"));

        // Verify compact JSON (single line, no pretty-print indentation) & zero secrets on disk
        let raw_file = fs::read_to_string(td.path().join("inbound-events.json")).unwrap();
        assert!(!raw_file.contains("should-be-redacted"));
        assert!(!raw_file.contains('\n'), "outbox JSON must be compact");

        // Ack event 1, then verify the bounded seen_event_ids ring STILL deduplicates it!
        let acked = outbox.poll(Some(1), 0).await;
        assert!(acked.events.is_empty());
        assert_eq!(acked.cursor, 1);
        assert!(
            !outbox.push(make_ev(), &[]),
            "acked eventId must remain deduplicated in recent ring"
        );

        // Reopen from disk preserves lastSeq AND seenEventIds ring across restarts
        let reopened = SlackInboundEvents::open(td.path()).unwrap();
        assert!(
            !reopened.push(make_ev(), &[]),
            "seenEventIds ring must survive connector restart"
        );
    }

    #[tokio::test]
    async fn stale_snapshot_cannot_overwrite_newer_event_on_interleaved_poll_and_push() {
        let td = tempfile::tempdir().unwrap();
        let outbox = Arc::new(SlackInboundEvents::open(td.path()).unwrap());

        let mk = |n: u32| SlackIncomingEvent {
            id: slack_message_event_id("T123", "C123", &format!("170000000{n}.000100")),
            event_type: "message.received".to_owned(),
            resource_id: "C123".to_owned(),
            channel: "C123".to_owned(),
            actor: Some("U999".to_owned()),
            message_id: format!("170000000{n}.000100"),
            text: format!("msg #{n}"),
            occurred_at: Utc::now().to_rfc3339(),
            received_at: Utc::now().to_rfc3339(),
            payload: json!({}),
        };

        for n in 1..=5 {
            assert!(outbox.push(mk(n), &[]));
        }
        let _ = outbox.poll(Some(5), 0).await;

        // Capture a stale snapshot representing ack=5 right before event 6 arrives
        let (stale_rev, stale_bytes) = {
            let guard = outbox.state.lock().expect("slack outbox lock");
            (
                guard.persist_rev,
                serialize_compact_snapshot(&guard).unwrap(),
            )
        };

        // Event 6 arrives and persists with a higher monotonic persist_rev
        assert!(outbox.push(mk(6), &[]));
        outbox.flush().await;

        // Delayed stale schedule(rev <= latest_scheduled_rev) arrives AFTER event 6 -> MUST be ignored!
        outbox.persist.schedule(stale_rev, stale_bytes);
        outbox.flush().await;

        // Reopen from disk and assert last_seq == 6 and event 6 is intact!
        let reopened = SlackInboundEvents::open(td.path()).unwrap();
        let after = reopened.poll(Some(5), 0).await;
        assert_eq!(after.cursor, 6);
        assert_eq!(after.events.len(), 1);
        assert_eq!(after.events[0].text, "msg #6");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn flush_and_poll_never_lose_notify_waiters_wakeup() {
        let td = tempfile::tempdir().unwrap();
        let outbox = Arc::new(SlackInboundEvents::open(td.path()).unwrap());

        // 1. Deterministic check: simulate `in_flight = true` with no active writer, start `flush()`,
        // wait until it registers on `idle_notify`, then complete `in_flight = false` + `notify_waiters()`.
        {
            let mut slot = outbox.persist.slot.lock().expect("persist slot");
            slot.in_flight = true;
        }
        let o_flush = Arc::clone(&outbox);
        let flush_task = tokio::spawn(async move {
            o_flush.flush().await;
        });
        tokio::time::sleep(Duration::from_millis(15)).await;
        {
            let mut slot = outbox.persist.slot.lock().expect("persist slot");
            slot.in_flight = false;
            outbox.persist.idle_notify.notify_waiters();
        }
        tokio::time::timeout(Duration::from_secs(2), flush_task)
            .await
            .expect("flush must wake when idle_notify fires")
            .unwrap();

        // 2. Rapid interleaved schedule/flush + poll/push stress: before `.enable()`, drain_blocking
        // finishing between dropping `slot` and polling `notified.await` would permanently hang flush().
        for n in 1..=80u32 {
            let ev = SlackIncomingEvent {
                id: slack_message_event_id("T123", "C123", &format!("17000001{n:02}.000100")),
                event_type: "message.received".to_owned(),
                resource_id: "C123".to_owned(),
                channel: "C123".to_owned(),
                actor: Some("U999".to_owned()),
                message_id: format!("17000001{n:02}.000100"),
                text: format!("burst #{n}"),
                occurred_at: Utc::now().to_rfc3339(),
                received_at: Utc::now().to_rfc3339(),
                payload: json!({}),
            };
            let prev_cursor = if n == 1 { None } else { Some((n - 1) as u64) };
            let o_poll = Arc::clone(&outbox);
            let poll_task = tokio::spawn(async move { o_poll.poll(prev_cursor, 5).await });
            assert!(outbox.push(ev, &[]));
            tokio::time::timeout(Duration::from_secs(3), outbox.flush())
                .await
                .expect("flush must not hang on rapid push/drain races");
            let resp = tokio::time::timeout(Duration::from_secs(3), poll_task)
                .await
                .expect("poll must not miss concurrent push wakeup")
                .unwrap();
            assert_eq!(resp.events.len(), 1);
            assert_eq!(resp.cursor, n as u64);
        }
    }
}
