//! Durable per-account Signal inbound event outbox and long-poll wakeup bridge (`Spec 010.7`).
//!
//! - Stores newly received ordinary incoming Signal messages in `<state_dir>/inbound-events.json`
//!   (`0600` at creation, atomic write + `sync_all` + rename + parent dir fsync, monotonic `lastSeq`)
//! - Persist-before-mutate: on disk error, in-memory state is unchanged and `.tmp` is cleaned up
//! - Backs up corrupt outbox files instead of silently swallowing corruption
//! - Handles stale cursors (`after_seq > last_seq`) without deleting newly queued events
//! - Retains up to 5,000 pending entries and 24 hours max age; deduplicates by message ID
//! - Supports `signal_poll_events(cursor, waitSeconds <= 20)` woken immediately via `Notify`

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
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
use tracing::warn;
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actor_aliases: Vec<String>,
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

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedOutbox {
    last_seq: u64,
    entries: Vec<OutboxEntry>,
}

#[derive(Clone)]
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
            match serde_json::from_slice::<PersistedOutbox>(&bytes) {
                Ok(persisted) => {
                    last_seq = persisted.last_seq;
                    for entry in persisted.entries {
                        last_seq = last_seq.max(entry.seq);
                        seen_event_ids.insert(entry.event_id.clone());
                        entries.insert(entry.seq, entry);
                    }
                }
                Err(err) => {
                    let backup = path
                        .with_extension(format!("json.corrupt-{}", Utc::now().timestamp_millis()));
                    let _ = fs::rename(&path, &backup);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = fs::set_permissions(&backup, fs::Permissions::from_mode(0o600));
                    }
                    warn!(
                        error = %err,
                        backup = %backup.display(),
                        "Backed up corrupt Signal inbound outbox and initialized fresh epoch"
                    );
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

    fn snapshot_payload(&self) -> PersistedOutbox {
        PersistedOutbox {
            last_seq: self.last_seq,
            entries: self.entries.values().cloned().collect(),
        }
    }

    fn prune_in_place(&mut self, now_ms: i64) -> bool {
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

    /// Stage an insert onto a candidate copy without mutating `self` until disk persistence succeeds.
    fn stage_insert(&self, mut event: IncomingSignalEvent, now_ms: i64) -> Option<Self> {
        if self.seen_event_ids.contains(&event.id) {
            return None;
        }
        let mut next = self.clone();
        event.text = event
            .text
            .chars()
            .take(SIGNAL_EVENT_MAX_TEXT_CHARS)
            .collect();
        next.last_seq = next.last_seq.saturating_add(1);
        let seq = next.last_seq;
        next.seen_event_ids.insert(event.id.clone());
        next.entries.insert(
            seq,
            OutboxEntry {
                seq,
                event_id: event.id.clone(),
                received_ms: now_ms,
                body: event,
            },
        );
        next.prune_in_place(now_ms);
        Some(next)
    }

    /// Stage acknowledgement (`seq <= cursor`) onto a candidate copy.
    fn stage_acknowledge(&self, cursor: u64) -> Option<Self> {
        let mut next = self.clone();
        let before = next.entries.len();
        next.entries.retain(|&seq, _| seq > cursor);
        if next.entries.len() != before {
            next.seen_event_ids = next.entries.values().map(|e| e.event_id.clone()).collect();
            Some(next)
        } else {
            None
        }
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
}

fn persist_outbox_atomic(path: &Path, payload: &PersistedOutbox) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| CoreError::unavailable("signal_outbox_io", e.to_string()))?;
    }
    let bytes = serde_json::to_vec(payload)
        .map_err(|e| CoreError::unavailable("signal_outbox_serialize", e.to_string()))?;
    let tmp = path.with_extension(format!("json.tmp-{}", Uuid::new_v4().simple()));

    let write_res = (|| -> Result<(), std::io::Error> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(CoreError::unavailable("signal_outbox_io", err.to_string()));
    }

    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(CoreError::unavailable("signal_outbox_io", err.to_string()));
    }

    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

async fn persist_outbox_async(path: PathBuf, payload: PersistedOutbox) -> Result<(), CoreError> {
    tokio::task::spawn_blocking(move || persist_outbox_atomic(&path, &payload))
        .await
        .map_err(|e| CoreError::unavailable("signal_outbox_join", e.to_string()))?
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
    /// Persists to disk BEFORE mutating in-memory state.
    pub async fn record(&self, event: IncomingSignalEvent) -> Result<bool, CoreError> {
        let now_ms = Utc::now().timestamp_millis();
        let mut guard = self.state.lock().await;
        let Some(candidate) = guard.stage_insert(event, now_ms) else {
            return Ok(false);
        };
        let path = candidate.path.clone();
        let payload = candidate.snapshot_payload();
        persist_outbox_async(path, payload).await?;
        *guard = candidate;
        drop(guard);
        self.notify.notify_waiters();
        Ok(true)
    }

    /// Blocking (for up to `wait_seconds <= 20`) poll for events strictly after `cursor`.
    /// Passing a valid `cursor <= last_seq` acknowledges and deletes entries `<= cursor`.
    /// If `cursor > last_seq` (stale cursor after outbox reset/recovery), preserves queued entries
    /// and delivers from 0 so no events are lost (PG dedupe keys prevent duplicate routine runs).
    pub async fn poll(&self, cursor: Option<u64>, wait_seconds: u64) -> Result<Value, CoreError> {
        let raw_cursor = cursor.unwrap_or(0);
        let wait_ms = wait_seconds.min(20).saturating_mul(1_000);

        let effective_after = {
            let mut guard = self.state.lock().await;
            let now_ms = Utc::now().timestamp_millis();
            let mut pruned = guard.clone();
            if pruned.prune_in_place(now_ms)
                && persist_outbox_async(pruned.path.clone(), pruned.snapshot_payload())
                    .await
                    .is_ok()
            {
                *guard = pruned;
            }

            let effective = if raw_cursor > guard.last_seq {
                warn!(
                    stale_cursor = raw_cursor,
                    outbox_last_seq = guard.last_seq,
                    "Signal poll cursor exceeds outbox epoch; delivering from 0 without deleting queued events"
                );
                0
            } else {
                if raw_cursor > 0
                    && let Some(acked) = guard.stage_acknowledge(raw_cursor)
                    && persist_outbox_async(acked.path.clone(), acked.snapshot_payload())
                        .await
                        .is_ok()
                {
                    *guard = acked;
                }
                raw_cursor
            };

            let (events, mut next_cursor) = guard.read_batch(effective);
            if raw_cursor > guard.last_seq && next_cursor.is_none() {
                next_cursor = Some(guard.last_seq);
            }
            if !events.is_empty() || wait_ms == 0 || self.closed.load(Ordering::Acquire) {
                return Ok(json!({
                    "events": events,
                    "cursor": next_cursor,
                }));
            }
            effective
        };

        let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);
        loop {
            let notified = self.notify.notified();
            {
                let guard = self.state.lock().await;
                let (events, mut next_cursor) = guard.read_batch(effective_after);
                if raw_cursor > guard.last_seq && next_cursor.is_none() {
                    next_cursor = Some(guard.last_seq);
                }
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
                let (events, mut next_cursor) = guard.read_batch(effective_after);
                if raw_cursor > guard.last_seq && next_cursor.is_none() {
                    next_cursor = Some(guard.last_seq);
                }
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
            actor_aliases: vec!["+15551234567".to_owned()],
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

        assert!(outbox.record(sample_event("ev-1", "hello")).await.unwrap());
        assert!(!outbox.record(sample_event("ev-1", "hello")).await.unwrap());

        let outbox2 = Arc::new(SignalInboundEvents::open(td.path()).unwrap());
        let batch1 = outbox2.poll(None, 0).await.unwrap();
        assert_eq!(batch1["events"].as_array().unwrap().len(), 1);
        assert_eq!(batch1["cursor"], json!(1));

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

    #[tokio::test]
    async fn corrupt_outbox_is_backed_up_and_stale_cursor_does_not_drop_new_events() {
        let td = tempfile::tempdir().unwrap();
        let outbox_path = td.path().join("inbound-events.json");
        fs::write(&outbox_path, b"{not-valid-json").unwrap();

        let outbox = SignalInboundEvents::open(td.path()).unwrap();
        let backups: Vec<_> = fs::read_dir(td.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(backups.len(), 1, "corrupt outbox file must be backed up");

        outbox.record(sample_event("ev-a", "first")).await.unwrap();
        outbox.record(sample_event("ev-b", "second")).await.unwrap();

        // PG holds stale cursor=50 while fresh outbox epoch is at last_seq=2:
        // must NOT delete ev-a / ev-b and must deliver both with new cursor=2!
        let batch = outbox.poll(Some(50), 0).await.unwrap();
        let evs = batch["events"].as_array().unwrap();
        assert_eq!(evs.len(), 2);
        assert_eq!(evs[0]["id"], json!("ev-a"));
        assert_eq!(evs[1]["id"], json!("ev-b"));
        assert_eq!(batch["cursor"], json!(2));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn readonly_dir_fails_persist_without_mutating_memory_or_leaving_tmp() {
        use std::os::unix::fs::PermissionsExt;

        let td = tempfile::tempdir().unwrap();
        let outbox = SignalInboundEvents::open(td.path()).unwrap();
        fs::set_permissions(td.path(), fs::Permissions::from_mode(0o500)).unwrap();

        let err = outbox.record(sample_event("ev-fail", "blocked")).await;
        assert!(err.is_err());

        // Restore writability: zero .tmp files left, and same event ID can now be recorded cleanly!
        fs::set_permissions(td.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let leftovers: Vec<_> = fs::read_dir(td.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty());

        assert!(
            outbox
                .record(sample_event("ev-fail", "now succeeds"))
                .await
                .unwrap()
        );
    }
}
