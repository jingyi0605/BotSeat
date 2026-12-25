//! Durable per-account Signal inbound event outbox and long-poll wakeup bridge (`Spec 010.7`).
//!
//! - Stores newly received ordinary incoming Signal messages in `<state_dir>/inbound-events.json`
//!   (`0600`, atomic write + `sync_all` + rename, monotonic `lastSeq`)
//! - Retains up to 5,000 pending entries and 24 hours max age
//! - Deduplicates by stable message ID (`SHA-256([chat, sender, timestamp])`)
//! - Supports `signal_poll_events(cursor, waitSeconds <= 20)` woken immediately via `Notify`

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use botseat_core::CoreError;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, Notify};
use uuid::Uuid;

pub const SIGNAL_EVENT_RETENTION_MS: i64 = 24 * 60 * 60 * 1000;
pub const SIGNAL_EVENT_MAX_PENDING: usize = 5_000;
pub const SIGNAL_EVENT_BATCH_SIZE: usize = 50;
pub const SIGNAL_EVENT_MAX_TEXT_CHARS: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IncomingSignalEvent {
    pub id: String,
    pub kind: String,
    pub resource_id: String,
    pub actor: String,
    pub message_id: String,
    pub text: String,
    pub occurred_at: String,
    pub received_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OutboxEntry {
    seq: u64,
    event_id: String,
    received_ms: i64,
    body: IncomingSignalEvent,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedOutbox {
    last_seq: u64,
    entries: Vec<OutboxEntry>,
}

struct OutboxState {
    path: PathBuf,
    last_seq: u64,
    entries: BTreeMap<u64, OutboxEntry>,
    seen_event_ids: HashSet<String>,
}

impl OutboxState {
    fn open(store_dir: &Path) -> Result<Self, CoreError> {
        let path = store_dir.join("inbound-events.json");
        let mut last_seq = 0u64;
        let mut entries = BTreeMap::new();
        let mut seen_event_ids = HashSet::new();

        if path.is_file() {
            let bytes = fs::read(&path)
                .map_err(|e| CoreError::unavailable("signal_outbox_read_error", e.to_string()))?;
            if let Ok(persisted) = serde_json::from_slice::<PersistedOutbox>(&bytes) {
                last_seq = persisted.last_seq;
                for entry in persisted.entries {
                    last_seq = last_seq.max(entry.seq);
                    seen_event_ids.insert(entry.event_id.clone());
                    entries.insert(entry.seq, entry);
                }
            }
        }

        Ok(Self {
            path,
            last_seq,
            entries,
            seen_event_ids,
        })
    }

    fn prune(&mut self, now_ms: i64) -> bool {
        let cutoff = now_ms.saturating_sub(SIGNAL_EVENT_RETENTION_MS);
        let before = self.entries.len();
        self.entries.retain(|_, e| e.received_ms >= cutoff);
        while self.entries.len() > SIGNAL_EVENT_MAX_PENDING {
            if let Some((&oldest_seq, _)) = self.entries.iter().next() {
                self.entries.remove(&oldest_seq);
            } else {
                break;
            }
        }
        let changed = self.entries.len() != before;
        if changed {
            self.seen_event_ids = self.entries.values().map(|e| e.event_id.clone()).collect();
        }
        changed
    }

    fn insert(&mut self, mut event: IncomingSignalEvent, now_ms: i64) -> Result<bool, CoreError> {
        if self.seen_event_ids.contains(&event.id) {
            return Ok(false);
        }
        event.text = event
            .text
            .chars()
            .take(SIGNAL_EVENT_MAX_TEXT_CHARS)
            .collect();
        self.last_seq = self.last_seq.saturating_add(1);
        let seq = self.last_seq;
        self.seen_event_ids.insert(event.id.clone());
        self.entries.insert(
            seq,
            OutboxEntry {
                seq,
                event_id: event.id.clone(),
                received_ms: now_ms,
                body: event,
            },
        );
        self.prune(now_ms);
        self.persist()?;
        Ok(true)
    }

    fn acknowledge(&mut self, cursor: u64) -> Result<bool, CoreError> {
        let before = self.entries.len();
        self.entries.retain(|&seq, _| seq > cursor);
        if self.entries.len() != before {
            self.seen_event_ids = self.entries.values().map(|e| e.event_id.clone()).collect();
            self.persist()?;
            return Ok(true);
        }
        Ok(false)
    }

    fn read_batch(&self, after_seq: u64) -> (Vec<IncomingSignalEvent>, Option<u64>) {
        let mut events = Vec::new();
        let mut max_seq = if after_seq > 0 { Some(after_seq) } else { None };
        for (&seq, entry) in self.entries.range((after_seq.saturating_add(1))..) {
            events.push(entry.body.clone());
            max_seq = Some(seq);
            if events.len() >= SIGNAL_EVENT_BATCH_SIZE {
                break;
            }
        }
        (events, max_seq)
    }

    fn persist(&self) -> Result<(), CoreError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| CoreError::unavailable("signal_outbox_io", e.to_string()))?;
        }
        let payload = PersistedOutbox {
            last_seq: self.last_seq,
            entries: self.entries.values().cloned().collect(),
        };
        let bytes = serde_json::to_vec(&payload)
            .map_err(|e| CoreError::unavailable("signal_outbox_serialize", e.to_string()))?;
        let tmp = self
            .path
            .with_extension(format!("json.tmp-{}", Uuid::new_v4().simple()));
        {
            let mut file = fs::File::create(&tmp)
                .map_err(|e| CoreError::unavailable("signal_outbox_io", e.to_string()))?;
            file.write_all(&bytes)
                .map_err(|e| CoreError::unavailable("signal_outbox_io", e.to_string()))?;
            file.sync_all()
                .map_err(|e| CoreError::unavailable("signal_outbox_io", e.to_string()))?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &self.path)
            .map_err(|e| CoreError::unavailable("signal_outbox_io", e.to_string()))?;
        Ok(())
    }
}

/// Thread-safe durable Signal inbound event queue with instant long-poll notification.
pub struct SignalInboundEvents {
    state: Arc<Mutex<OutboxState>>,
    notify: Arc<Notify>,
    closed: Arc<AtomicBool>,
}

impl SignalInboundEvents {
    pub fn open(store_dir: &Path) -> Result<Self, CoreError> {
        let state = OutboxState::open(store_dir)?;
        Ok(Self {
            state: Arc::new(Mutex::new(state)),
            notify: Arc::new(Notify::new()),
            closed: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Record a newly received ordinary incoming Signal message and wake any waiting long-poll.
    pub async fn record(&self, event: IncomingSignalEvent) -> Result<bool, CoreError> {
        let now_ms = Utc::now().timestamp_millis();
        let inserted = {
            let mut guard = self.state.lock().await;
            guard.insert(event, now_ms)?
        };
        if inserted {
            self.notify.notify_waiters();
        }
        Ok(inserted)
    }

    /// Blocking (for up to `wait_seconds <= 20`) poll for events strictly after `cursor`.
    /// Passing a non-zero `cursor` acknowledges and deletes entries `<= cursor`.
    pub async fn poll(&self, cursor: Option<u64>, wait_seconds: u64) -> Result<Value, CoreError> {
        let after_seq = cursor.unwrap_or(0);
        let wait_ms = wait_seconds.min(20).saturating_mul(1_000);

        {
            let mut guard = self.state.lock().await;
            let now_ms = Utc::now().timestamp_millis();
            if guard.prune(now_ms) {
                let _ = guard.persist();
            }
            if after_seq > 0 {
                let _ = guard.acknowledge(after_seq);
            }
            let (events, next_cursor) = guard.read_batch(after_seq);
            if !events.is_empty() || wait_ms == 0 || self.closed.load(Ordering::Acquire) {
                return Ok(json!({
                    "events": events,
                    "cursor": next_cursor,
                }));
            }
        }

        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
        loop {
            let notified = self.notify.notified();
            {
                let guard = self.state.lock().await;
                let (events, next_cursor) = guard.read_batch(after_seq);
                if !events.is_empty() || self.closed.load(Ordering::Acquire) {
                    return Ok(json!({
                        "events": events,
                        "cursor": next_cursor,
                    }));
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                let guard = self.state.lock().await;
                let (events, next_cursor) = guard.read_batch(after_seq);
                return Ok(json!({
                    "events": events,
                    "cursor": next_cursor,
                }));
            }
            let _ = tokio::time::timeout(deadline - now, notified).await;
        }
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_event(id: &str, text: &str) -> IncomingSignalEvent {
        IncomingSignalEvent {
            id: id.to_owned(),
            kind: "message.received".to_owned(),
            resource_id: "contact:11111111-2222-3333-4444-555555555555".to_owned(),
            actor: "11111111-2222-3333-4444-555555555555".to_owned(),
            message_id: id.to_owned(),
            text: text.to_owned(),
            occurred_at: "2026-12-25T10:00:00Z".to_owned(),
            received_at: "2026-12-25T10:00:01Z".to_owned(),
        }
    }

    #[tokio::test]
    async fn persists_deduplicates_acknowledges_and_wakes_long_poll() {
        let td = tempfile::tempdir().unwrap();
        let outbox = Arc::new(SignalInboundEvents::open(td.path()).unwrap());

        // Deduplicates same event id
        assert!(outbox.record(sample_event("ev-1", "hello")).await.unwrap());
        assert!(!outbox.record(sample_event("ev-1", "hello")).await.unwrap());

        // Survives reopen with monotonic sequence
        let outbox2 = Arc::new(SignalInboundEvents::open(td.path()).unwrap());
        let batch1 = outbox2.poll(None, 0).await.unwrap();
        assert_eq!(batch1["events"].as_array().unwrap().len(), 1);
        assert_eq!(batch1["cursor"], json!(1));

        // Acknowledge cursor=1 and wake a concurrent long-poll when ev-2 arrives
        let waiter = Arc::clone(&outbox2);
        let handle = tokio::spawn(async move { waiter.poll(Some(1), 5).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(
            outbox2
                .record(sample_event("ev-2", "second"))
                .await
                .unwrap()
        );

        let batch2 = handle.await.unwrap();
        assert_eq!(batch2["events"].as_array().unwrap().len(), 1);
        assert_eq!(batch2["events"][0]["id"], json!("ev-2"));
        assert_eq!(batch2["cursor"], json!(2));
    }
}
