//! Crash-safe pure-Rust local persistence for the Signal connector (`Spec 010.7`).
//!
//! - Stores per-account identity binding, collected ordinary messages (excluding disappearing and
//!   view-once items), edit revision chains, deletion tombstones, attachment redactions, and an
//!   fsynced idempotent send ledger in `<state_dir>/store.json` (`0600` at creation, atomic rename,
//!   parent directory fsync).
//! - Persist-before-mutate: every state transition is staged on a candidate copy and committed to
//!   memory only after `persist_atomic` succeeds.
//! - Jackson null-safe field extraction: explicit JSON `null` values fall through to secondary keys.
//! - Bounded compaction (`MAX_STORED_MESSAGES`, `MAX_STORED_SENDS` preserving `"unknown"` entries)
//!   and off-reactor `spawn_blocking` persistence helpers for async paths.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use botseat_core::{CoreError, sha256_hex};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::connectors::signal::inbound_events::{IncomingSignalEvent, SIGNAL_EVENT_MAX_TEXT_CHARS};

const MAX_IDENTIFIER_LEN: usize = 512;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
pub const MAX_STORED_MESSAGES: usize = 50_000;
pub const MAX_STORED_SENDS: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalAccount {
    pub aci: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAttachment {
    pub id: String,
    pub content_type: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredMessage {
    sequence: u64,
    id: String,
    chat: String,
    sender: String,
    timestamp: i64,
    body: Option<String>,
    attachments: Vec<StoredAttachment>,
    deleted: bool,
    revision: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendOutcome {
    pub existing: bool,
    pub state: String,
    pub result: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendLedgerEntry {
    fingerprint: String,
    state: String,
    result: Option<Value>,
    #[serde(default)]
    recorded_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentLookup {
    pub chat: String,
    pub sender: String,
}

/// Preview result from staging an incoming `receive` envelope prior to disk commit.
/// Intentionally holds NO snapshot of `PersistedStore` so a stale clone can never clobber
/// concurrent `begin_send_async`, `finish_send_async`, or `bind_async` mutations.
pub struct StagedCapture {
    pub changed: bool,
    pub incoming: Option<IncomingSignalEvent>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedStore {
    version: u32,
    identity: Option<SignalAccount>,
    next_sequence: u64,
    messages: Vec<StoredMessage>,
    /// Keyed by `rev_key(chat, sender, ts)` -> original message timestamp.
    revisions: BTreeMap<String, i64>,
    /// Keys `rev_key(chat, sender, original_ts)` observed locally as non-deleted arrivals.
    observations: BTreeSet<String>,
    /// Keys `rev_key(chat, sender, original_ts)` whose attachments were redacted by deletion sync.
    attachment_redactions: BTreeSet<String>,
    /// Idempotent send ledger keyed by `requestId`.
    sends: BTreeMap<String, SendLedgerEntry>,
}

struct StoreInner {
    path: PathBuf,
    data: PersistedStore,
    active_account: Option<SignalAccount>,
}

/// Durable account-scoped message store and idempotent send ledger.
pub struct SignalStore {
    inner: Mutex<StoreInner>,
    /// Serializes async disk writes without holding `inner` across `spawn_blocking`.
    write_gate: tokio::sync::Mutex<()>,
}

impl SignalStore {
    pub fn open(store_dir: &Path) -> Result<Self, CoreError> {
        fs::create_dir_all(store_dir)
            .map_err(|e| CoreError::unavailable("signal_store_io", e.to_string()))?;
        let path = store_dir.join("store.json");
        let data = if path.is_file() {
            let bytes = fs::read(&path)
                .map_err(|e| CoreError::unavailable("signal_store_io", e.to_string()))?;
            serde_json::from_slice::<PersistedStore>(&bytes)
                .map_err(|e| CoreError::unavailable("signal_store_corrupt", e.to_string()))?
        } else {
            let empty = PersistedStore {
                version: 1,
                ..Default::default()
            };
            persist_atomic(&path, &empty)?;
            empty
        };
        Ok(Self {
            inner: Mutex::new(StoreInner {
                path,
                data,
                active_account: None,
            }),
            write_gate: tokio::sync::Mutex::new(()),
        })
    }

    pub fn has_bound_identity(&self) -> bool {
        self.inner
            .lock()
            .expect("signal store mutex")
            .data
            .identity
            .is_some()
    }

    /// Test-only synchronous bind helper (bypasses `write_gate`; production uses `bind_async`).
    #[cfg(test)]
    fn bind(&self, account: &SignalAccount) -> Result<(), CoreError> {
        let mut guard = self.inner.lock().expect("signal store mutex");
        let mut candidate = guard.data.clone();
        if let Some(ref existing) = candidate.identity
            && existing.aci != account.aci
        {
            return Err(CoreError::conflict(
                "signal_account_mismatch",
                "This state directory is already bound to a different Signal account. Create a fresh connection or remove the old account first.",
            ));
        }
        candidate.identity = Some(account.clone());
        persist_atomic(&guard.path, &candidate)?;
        guard.data = candidate;
        guard.active_account = Some(account.clone());
        Ok(())
    }

    /// Off-reactor async variant of `bind`.
    pub async fn bind_async(self: &Arc<Self>, account: &SignalAccount) -> Result<(), CoreError> {
        let _gate = self.write_gate.lock().await;
        let (path, candidate) = {
            let guard = self.inner.lock().expect("signal store mutex");
            let mut candidate = guard.data.clone();
            if let Some(ref existing) = candidate.identity
                && existing.aci != account.aci
            {
                return Err(CoreError::conflict(
                    "signal_account_mismatch",
                    "This state directory is already bound to a different Signal account. Create a fresh connection or remove the old account first.",
                ));
            }
            candidate.identity = Some(account.clone());
            (guard.path.clone(), candidate)
        };
        let to_write = candidate.clone();
        tokio::task::spawn_blocking(move || persist_atomic(&path, &to_write))
            .await
            .map_err(|e| CoreError::unavailable("signal_store_join", e.to_string()))??;
        let mut guard = self.inner.lock().expect("signal store mutex");
        guard.data = candidate;
        guard.active_account = Some(account.clone());
        Ok(())
    }

    /// Stage a `receive` envelope on a dry-run copy WITHOUT mutating disk or memory and WITHOUT
    /// retaining a stale store snapshot. Allows callers to durably record `staged.incoming` into
    /// the wake outbox before calling `commit_capture_async(&params)` so transient outbox
    /// failures remain cleanly replayable.
    pub fn stage_capture(&self, params: &Value) -> Result<Option<StagedCapture>, CoreError> {
        let guard = self.inner.lock().expect("signal store mutex");
        let Some(account) = guard.active_account.clone() else {
            return Ok(None);
        };
        let Some(envelope) = extract_receive_envelope(params, &account) else {
            return Ok(None);
        };
        let mut preview = guard.data.clone();
        let (changed, incoming) = capture_envelope(&mut preview, &account, envelope);
        Ok(Some(StagedCapture { changed, incoming }))
    }

    /// Re-apply a previously staged `receive` envelope against the CURRENT store state under
    /// `write_gate` and persist off-reactor (persist-before-mutate). Concurrent `bind_async`,
    /// `begin_send_async`, and `finish_send_async` updates that ran while the wake outbox was
    /// flushing are always preserved.
    pub async fn commit_capture_async(self: &Arc<Self>, params: &Value) -> Result<(), CoreError> {
        let _gate = self.write_gate.lock().await;
        let (path, candidate) = {
            let guard = self.inner.lock().expect("signal store mutex");
            let Some(account) = guard.active_account.clone() else {
                return Ok(());
            };
            let Some(envelope) = extract_receive_envelope(params, &account) else {
                return Ok(());
            };
            let mut candidate = guard.data.clone();
            let (changed, _) = capture_envelope(&mut candidate, &account, envelope);
            if !changed {
                return Ok(());
            }
            compact_store(&mut candidate);
            (guard.path.clone(), candidate)
        };
        let to_write = candidate.clone();
        tokio::task::spawn_blocking(move || persist_atomic(&path, &to_write))
            .await
            .map_err(|e| CoreError::unavailable("signal_store_join", e.to_string()))??;
        let mut guard = self.inner.lock().expect("signal store mutex");
        guard.data = candidate;
        Ok(())
    }

    /// Test-only synchronous persist-before-mutate capture helper (bypasses `write_gate`;
    /// production uses `stage_capture` + `commit_capture_async`).
    #[cfg(test)]
    fn capture(&self, params: &Value) -> Result<Option<IncomingSignalEvent>, CoreError> {
        let mut guard = self.inner.lock().expect("signal store mutex");
        let Some(account) = guard.active_account.clone() else {
            return Ok(None);
        };
        let Some(envelope) = extract_receive_envelope(params, &account) else {
            return Ok(None);
        };
        let mut candidate = guard.data.clone();
        let (changed, incoming) = capture_envelope(&mut candidate, &account, envelope);
        if changed {
            compact_store(&mut candidate);
            persist_atomic(&guard.path, &candidate)?;
            guard.data = candidate;
        }
        Ok(incoming)
    }

    /// List locally collected ordinary messages newest arrival first.
    pub fn list(
        &self,
        chat: Option<&str>,
        query: Option<&str>,
        before: Option<u64>,
        limit: Option<u64>,
    ) -> Result<Value, CoreError> {
        let limit = limit.unwrap_or(50);
        let before = before.unwrap_or(MAX_SAFE_INTEGER);
        if !(1..=100).contains(&limit) || !(1..=MAX_SAFE_INTEGER).contains(&before) {
            return Err(CoreError::validation(
                "signal_invalid_list_args",
                "limit must be between 1 and 100 and before must be a positive cursor integer.",
            ));
        }
        let guard = self.inner.lock().expect("signal store mutex");
        let mut matched: Vec<&StoredMessage> = guard
            .data
            .messages
            .iter()
            .filter(|m| !m.deleted)
            .filter(|m| m.sequence < before)
            .filter(|m| chat.is_none_or(|c| m.chat == c))
            .filter(|m| query.is_none_or(|q| m.body.as_deref().is_some_and(|b| b.contains(q))))
            .collect();
        matched.sort_by(|a, b| b.sequence.cmp(&a.sequence));
        let take = usize::try_from(limit).unwrap_or(50);
        let has_more = matched.len() > take;
        let selected: Vec<&StoredMessage> = matched.into_iter().take(take).collect();
        let next_cursor = if has_more {
            selected.last().map(|m| json!(m.sequence))
        } else {
            None
        };
        let items: Vec<Value> = selected
            .into_iter()
            .map(|m| {
                json!({
                    "sequence": m.sequence,
                    "id": m.id,
                    "chat": m.chat,
                    "sender": m.sender,
                    "timestamp": m.timestamp,
                    "body": m.body,
                    "attachments": m.attachments,
                    "edited": m.revision > m.timestamp,
                })
            })
            .collect();

        Ok(json!({
            "messages": items,
            "nextCursor": next_cursor.unwrap_or(Value::Null),
            "historyScope": "Retains ordinary messages observed while this BotSeat Signal connector is online. Disappearing and view-once messages are not stored, delivered deletions clear local copies, and query matching is literal and case-sensitive.",
        }))
    }

    /// Validate that `(message_id, attachment_id)` exists on a non-deleted message in this store.
    pub fn attachment(
        &self,
        message_id: &str,
        attachment_id: &str,
    ) -> Result<AttachmentLookup, CoreError> {
        let guard = self.inner.lock().expect("signal store mutex");
        let found = guard
            .data
            .messages
            .iter()
            .find(|m| m.id == message_id && !m.deleted);
        let Some(row) = found else {
            return Err(CoreError::not_found(
                "signal_attachment_unavailable",
                "Requested attachment was not found in collected non-deleted messages for this account.",
            ));
        };
        if !row.attachments.iter().any(|a| a.id == attachment_id) {
            return Err(CoreError::not_found(
                "signal_attachment_unavailable",
                "Requested attachment was not found in collected non-deleted messages for this account.",
            ));
        }
        Ok(AttachmentLookup {
            chat: row.chat.clone(),
            sender: row.sender.clone(),
        })
    }

    /// Inspect whether `request_id` was previously recorded. Rejects payload mismatches.
    pub fn previous_send(
        &self,
        request_id: &str,
        payload_fingerprint: &str,
    ) -> Result<Option<SendOutcome>, CoreError> {
        let guard = self.inner.lock().expect("signal store mutex");
        check_existing_send(&guard.data, request_id, payload_fingerprint)
    }

    /// Test-only synchronous persist-before-mutate `begin_send` (bypasses `write_gate`;
    /// production uses `begin_send_async`).
    #[cfg(test)]
    fn begin_send(
        &self,
        request_id: &str,
        payload_fingerprint: &str,
    ) -> Result<SendOutcome, CoreError> {
        let mut guard = self.inner.lock().expect("signal store mutex");
        if let Some(prev) = check_existing_send(&guard.data, request_id, payload_fingerprint)? {
            return Ok(prev);
        }
        let mut candidate = guard.data.clone();
        candidate.sends.insert(
            request_id.to_owned(),
            SendLedgerEntry {
                fingerprint: payload_fingerprint.to_owned(),
                state: "unknown".to_owned(),
                result: None,
                recorded_at_ms: Utc::now().timestamp_millis(),
            },
        );
        compact_sends(&mut candidate.sends);
        persist_atomic(&guard.path, &candidate)?;
        guard.data = candidate;
        Ok(SendOutcome {
            existing: false,
            state: "unknown".to_owned(),
            result: None,
        })
    }

    /// Off-reactor serialized `begin_send` ensuring concurrent identical `request_id` calls
    /// never race past the ledger check.
    pub async fn begin_send_async(
        self: &Arc<Self>,
        request_id: &str,
        payload_fingerprint: &str,
    ) -> Result<SendOutcome, CoreError> {
        let _gate = self.write_gate.lock().await;
        let (path, candidate) = {
            let guard = self.inner.lock().expect("signal store mutex");
            if let Some(prev) = check_existing_send(&guard.data, request_id, payload_fingerprint)? {
                return Ok(prev);
            }
            let mut candidate = guard.data.clone();
            candidate.sends.insert(
                request_id.to_owned(),
                SendLedgerEntry {
                    fingerprint: payload_fingerprint.to_owned(),
                    state: "unknown".to_owned(),
                    result: None,
                    recorded_at_ms: Utc::now().timestamp_millis(),
                },
            );
            compact_sends(&mut candidate.sends);
            (guard.path.clone(), candidate)
        };
        let to_write = candidate.clone();
        tokio::task::spawn_blocking(move || persist_atomic(&path, &to_write))
            .await
            .map_err(|e| CoreError::unavailable("signal_store_join", e.to_string()))??;
        let mut guard = self.inner.lock().expect("signal store mutex");
        guard.data = candidate;
        Ok(SendOutcome {
            existing: false,
            state: "unknown".to_owned(),
            result: None,
        })
    }

    /// Test-only synchronous persist-before-mutate `finish_send` (bypasses `write_gate`;
    /// production uses `finish_send_async`).
    #[cfg(test)]
    fn finish_send(&self, request_id: &str, result: Value) -> Result<(), CoreError> {
        let mut guard = self.inner.lock().expect("signal store mutex");
        let mut candidate = guard.data.clone();
        if let Some(entry) = candidate.sends.get_mut(request_id) {
            entry.state = "sent".to_owned();
            entry.result = Some(result);
            persist_atomic(&guard.path, &candidate)?;
            guard.data = candidate;
        }
        Ok(())
    }

    /// Off-reactor persist-before-mutate `finish_send`.
    pub async fn finish_send_async(
        self: &Arc<Self>,
        request_id: &str,
        result: Value,
    ) -> Result<(), CoreError> {
        let _gate = self.write_gate.lock().await;
        let (path, candidate) = {
            let guard = self.inner.lock().expect("signal store mutex");
            let mut candidate = guard.data.clone();
            let Some(entry) = candidate.sends.get_mut(request_id) else {
                return Ok(());
            };
            entry.state = "sent".to_owned();
            entry.result = Some(result);
            (guard.path.clone(), candidate)
        };
        let to_write = candidate.clone();
        tokio::task::spawn_blocking(move || persist_atomic(&path, &to_write))
            .await
            .map_err(|e| CoreError::unavailable("signal_store_join", e.to_string()))??;
        let mut guard = self.inner.lock().expect("signal store mutex");
        guard.data = candidate;
        Ok(())
    }
}

fn check_existing_send(
    data: &PersistedStore,
    request_id: &str,
    payload_fingerprint: &str,
) -> Result<Option<SendOutcome>, CoreError> {
    let Some(existing) = data.sends.get(request_id) else {
        return Ok(None);
    };
    if existing.fingerprint != payload_fingerprint {
        return Err(CoreError::conflict(
            "signal_request_id_conflict",
            "requestId was previously recorded for a different recipient or message body.",
        ));
    }
    Ok(Some(SendOutcome {
        existing: true,
        state: existing.state.clone(),
        result: existing.result.clone(),
    }))
}

/// Extract the first non-empty string among `keys`, properly skipping explicit JSON `null` values
/// emitted by Jackson in `signal-cli`.
fn first_non_empty_str<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for &key in keys {
        if let Some(s) = obj.get(key).and_then(Value::as_str)
            && !s.is_empty()
            && s.len() <= MAX_IDENTIFIER_LEN
        {
            return Some(s);
        }
    }
    None
}

/// Extract the first positive integer timestamp among `keys`, skipping explicit JSON `null` values.
fn first_positive_ts(obj: &Value, keys: &[&str]) -> Option<i64> {
    for &key in keys {
        if let Some(ts) = obj.get(key).and_then(Value::as_i64)
            && ts > 0
        {
            return Some(ts);
        }
    }
    None
}

fn matches_account(raw: Option<&str>, account: &SignalAccount) -> bool {
    let Some(v) = raw else {
        return false;
    };
    v == account.aci || account.number.as_deref() == Some(v)
}

fn extract_receive_envelope<'a>(params: &'a Value, account: &SignalAccount) -> Option<&'a Value> {
    let value = params
        .get("result")
        .filter(|v| v.is_object())
        .unwrap_or(params);
    let acct_str = value.get("account").and_then(Value::as_str);
    if !matches_account(acct_str, account) {
        return None;
    }
    value.get("envelope").filter(|v| v.is_object())
}

fn canonical_addr(account: &SignalAccount, raw: &str) -> String {
    if account.number.as_deref() == Some(raw) {
        account.aci.clone()
    } else {
        raw.to_owned()
    }
}

pub(crate) fn compute_message_id(chat: &str, sender: &str, timestamp: i64) -> String {
    let serialized = serde_json::to_string(&json!([chat, sender, timestamp])).unwrap_or_default();
    sha256_hex(serialized.as_bytes())
}

fn rev_key(chat: &str, sender: &str, ts: i64) -> String {
    format!("{chat}\u{1f}{sender}\u{1f}{ts}")
}

fn compact_store(data: &mut PersistedStore) {
    if data.messages.len() > MAX_STORED_MESSAGES {
        let excess = data.messages.len() - MAX_STORED_MESSAGES;
        data.messages.drain(0..excess);
        let retained_keys: BTreeSet<String> = data
            .messages
            .iter()
            .map(|m| rev_key(&m.chat, &m.sender, m.timestamp))
            .collect();
        data.observations.retain(|k| retained_keys.contains(k));
        data.attachment_redactions
            .retain(|k| retained_keys.contains(k));
        data.revisions.retain(|k, orig| {
            if let Some(prefix) = k.rsplit_once('\u{1f}').map(|(p, _)| p) {
                retained_keys.contains(&format!("{prefix}\u{1f}{orig}"))
            } else {
                false
            }
        });
    }
    compact_sends(&mut data.sends);
}

fn compact_sends(sends: &mut BTreeMap<String, SendLedgerEntry>) {
    if sends.len() <= MAX_STORED_SENDS {
        return;
    }
    // Never evict `"unknown"` entries so uncertain sends remain inspectable.
    let mut sent_keys: Vec<(i64, String)> = sends
        .iter()
        .filter(|(_, e)| e.state == "sent")
        .map(|(k, e)| (e.recorded_at_ms, k.clone()))
        .collect();
    sent_keys.sort();
    let to_drop = sends.len().saturating_sub(MAX_STORED_SENDS);
    for (_, key) in sent_keys.into_iter().take(to_drop) {
        sends.remove(&key);
    }
}

fn capture_envelope(
    data: &mut PersistedStore,
    account: &SignalAccount,
    envelope: &Value,
) -> (bool, Option<IncomingSignalEvent>) {
    let mut changed = false;
    let sync = envelope.get("syncMessage").filter(|v| v.is_object());
    let source = first_non_empty_str(envelope, &["sourceUuid", "sourceNumber", "source"]);
    let source_number = first_non_empty_str(envelope, &["sourceNumber"]);

    if sync.is_some() && source.is_some() && !matches_account(source, account) {
        return (false, None);
    }

    if let Some(deletes) = sync
        .and_then(|s| s.get("deleteForMe"))
        .filter(|v| v.is_object())
        && apply_delete_for_me(data, account, deletes)
    {
        changed = true;
    }

    let sent = sync
        .and_then(|s| s.get("sentMessage"))
        .filter(|v| v.is_object());
    let edit = sent
        .and_then(|s| s.get("editMessage"))
        .filter(|v| v.is_object())
        .or_else(|| envelope.get("editMessage").filter(|v| v.is_object()));
    let message = edit
        .and_then(|e| e.get("dataMessage"))
        .filter(|v| v.is_object())
        .or(sent)
        .or_else(|| envelope.get("dataMessage").filter(|v| v.is_object()));
    let Some(msg) = message else {
        return (changed, None);
    };

    let is_sent_by_self = sent.is_some();
    let is_edit = edit.is_some();
    let raw_sender = if is_sent_by_self {
        Some(account.aci.as_str())
    } else {
        source
    };
    let group_id = msg
        .get("groupInfo")
        .filter(|v| v.is_object())
        .and_then(|g| first_non_empty_str(g, &["groupId"]));
    let raw_destination = group_id.or_else(|| {
        if let Some(s) = sent {
            first_non_empty_str(s, &["destinationUuid", "destinationNumber", "destination"])
                .or(Some(account.aci.as_str()))
        } else {
            raw_sender
        }
    });
    let target_ts = edit
        .and_then(|e| first_positive_ts(e, &["targetSentTimestamp"]))
        .or_else(|| first_positive_ts(msg, &["timestamp"]));
    let revision_ts = if is_edit {
        first_positive_ts(msg, &["timestamp"])
    } else {
        target_ts
    };

    let (Some(raw_sender), Some(raw_destination), Some(target_ts), Some(revision_ts)) =
        (raw_sender, raw_destination, target_ts, revision_ts)
    else {
        return (changed, None);
    };

    let sender = canonical_addr(account, raw_sender);
    let destination = if group_id.is_some() {
        raw_destination.to_owned()
    } else {
        canonical_addr(account, raw_destination)
    };
    let chat = if group_id.is_some() {
        format!("group:{destination}")
    } else {
        format!("contact:{destination}")
    };

    let original_ts = link_revision(data, &chat, &sender, target_ts, revision_ts);
    let msg_id = compute_message_id(&chat, &sender, original_ts);

    // Group admin deletion
    if let Some(admin_del) = msg.get("adminDelete").filter(|v| v.is_object())
        && group_id.is_some()
    {
        let author = first_non_empty_str(
            admin_del,
            &["targetAuthorUuid", "targetAuthorNumber", "targetAuthor"],
        );
        let del_ts = first_positive_ts(admin_del, &["targetTimestamp", "targetSentTimestamp"]);
        if let (Some(author), Some(del_ts)) = (author, del_ts) {
            tombstone(data, &chat, &canonical_addr(account, author), del_ts);
            changed = true;
        }
        return (changed, None);
    }

    // Remote sender deletion
    if let Some(del_ts) = msg
        .get("remoteDelete")
        .filter(|v| v.is_object())
        .and_then(|rd| first_positive_ts(rd, &["timestamp", "targetSentTimestamp"]))
    {
        tombstone(data, &chat, &sender, del_ts);
        return (true, None);
    }

    // Exclude disappearing and view-once messages (and tombstone any prior copy)
    let view_once = msg
        .get("viewOnce")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let expires_in = msg
        .get("expiresInSeconds")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if view_once || expires_in > 0 {
        tombstone(data, &chat, &sender, original_ts);
        return (true, None);
    }

    // Ignore control / metadata-only updates
    if msg
        .get("isExpirationUpdate")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || msg
            .get("isEndSession")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || msg
            .get("isProfileKeyUpdate")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        return (changed, None);
    }

    let redacted = data
        .attachment_redactions
        .contains(&rev_key(&chat, &sender, original_ts));
    let attachments: Vec<StoredAttachment> = if redacted {
        Vec::new()
    } else {
        msg.get("attachments")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|att| {
                        let id = att
                            .get("id")
                            .and_then(|v| match v {
                                Value::String(s) => Some(s.clone()),
                                Value::Number(n) => Some(n.to_string()),
                                _ => None,
                            })
                            .filter(|s| !s.is_empty())?;
                        Some(StoredAttachment {
                            id,
                            content_type: att
                                .get("contentType")
                                .and_then(Value::as_str)
                                .unwrap_or("application/octet-stream")
                                .to_owned(),
                            filename: att
                                .get("filename")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            size: att.get("size").and_then(Value::as_u64),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };

    let body = msg
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if body.is_none() && attachments.is_empty() {
        return (changed, None);
    }

    data.observations
        .insert(rev_key(&chat, &sender, original_ts));

    let mut newly_inserted = false;
    if let Some(existing) = data.messages.iter_mut().find(|m| m.id == msg_id) {
        if !existing.deleted && revision_ts > existing.revision {
            existing.body = body.clone();
            existing.attachments = attachments.clone();
            existing.revision = revision_ts;
            changed = true;
        }
    } else {
        data.next_sequence = data.next_sequence.saturating_add(1);
        data.messages.push(StoredMessage {
            sequence: data.next_sequence,
            id: msg_id.clone(),
            chat: chat.clone(),
            sender: sender.clone(),
            timestamp: original_ts,
            body: body.clone(),
            attachments: attachments.clone(),
            deleted: false,
            revision: revision_ts,
        });
        newly_inserted = true;
        changed = true;
    }

    // Emit wake event ONLY for newly arrived ordinary incoming messages from OTHER senders
    // (`sender != account.aci` prevents Note-to-Self / notifySelf dataMessages from looping).
    let incoming_event = if !is_sent_by_self && !is_edit && newly_inserted && sender != account.aci
    {
        let preview_text = body
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                attachments.first().map(|a| {
                    if let Some(ref fname) = a.filename
                        && !fname.trim().is_empty()
                    {
                        format!("[attachment: {}]", fname.trim())
                    } else {
                        "[attachment]".to_owned()
                    }
                })
            });
        preview_text.map(|text| {
            let mut actor_aliases = Vec::new();
            if let Some(num) = source_number
                && num != sender
            {
                actor_aliases.push(num.to_owned());
            }
            let occurred_at = DateTime::from_timestamp_millis(original_ts)
                .unwrap_or_else(Utc::now)
                .to_rfc3339();
            IncomingSignalEvent {
                id: msg_id.clone(),
                kind: "message.received".to_owned(),
                resource_id: chat,
                actor: sender,
                actor_aliases,
                message_id: msg_id,
                text: text.chars().take(SIGNAL_EVENT_MAX_TEXT_CHARS).collect(),
                occurred_at,
                received_at: Utc::now().to_rfc3339(),
            }
        })
    } else {
        None
    };

    (changed, incoming_event)
}

fn resolve_original(data: &PersistedStore, chat: &str, sender: &str, ts: i64) -> i64 {
    data.revisions
        .get(&rev_key(chat, sender, ts))
        .copied()
        .unwrap_or(ts)
}

fn link_revision(
    data: &mut PersistedStore,
    chat: &str,
    sender: &str,
    target: i64,
    revision: i64,
) -> i64 {
    let original = resolve_original(data, chat, sender, target);
    let other = resolve_original(data, chat, sender, revision);
    if other != original {
        let id_orig = compute_message_id(chat, sender, original);
        let id_other = compute_message_id(chat, sender, other);
        let matching_indices: Vec<usize> = data
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.id == id_orig || m.id == id_other)
            .map(|(idx, _)| idx)
            .collect();
        if !matching_indices.is_empty() {
            let keeper_seq = matching_indices
                .iter()
                .map(|&i| data.messages[i].sequence)
                .min()
                .unwrap();
            let latest_idx = *matching_indices
                .iter()
                .max_by_key(|&&i| data.messages[i].revision)
                .unwrap();
            let any_deleted = matching_indices.iter().any(|&i| data.messages[i].deleted);
            let latest_body = data.messages[latest_idx].body.clone();
            let latest_attachments = data.messages[latest_idx].attachments.clone();
            let latest_rev = data.messages[latest_idx].revision;
            let redacted = data
                .attachment_redactions
                .contains(&rev_key(chat, sender, original))
                || data
                    .attachment_redactions
                    .contains(&rev_key(chat, sender, other));

            data.messages
                .retain(|m| (m.id != id_orig && m.id != id_other) || m.sequence == keeper_seq);
            if let Some(keeper) = data.messages.iter_mut().find(|m| m.sequence == keeper_seq) {
                keeper.id = id_orig;
                keeper.timestamp = original;
                keeper.body = if any_deleted { None } else { latest_body };
                keeper.attachments = if any_deleted || redacted {
                    Vec::new()
                } else {
                    latest_attachments
                };
                keeper.deleted = any_deleted;
                keeper.revision = latest_rev;
            }
        }
        let prefix = format!("{chat}\u{1f}{sender}\u{1f}");
        for (k, v) in data.revisions.iter_mut() {
            if k.starts_with(&prefix) && *v == other {
                *v = original;
            }
        }
        let other_key = rev_key(chat, sender, other);
        let orig_key = rev_key(chat, sender, original);
        if data.observations.remove(&other_key) {
            data.observations.insert(orig_key.clone());
        }
        if data.attachment_redactions.remove(&other_key) {
            data.attachment_redactions.insert(orig_key);
        }
    }
    data.revisions
        .entry(rev_key(chat, sender, target))
        .or_insert(original);
    data.revisions
        .entry(rev_key(chat, sender, revision))
        .or_insert(original);
    original
}

fn tombstone(data: &mut PersistedStore, chat: &str, sender: &str, target: i64) {
    let original = link_revision(data, chat, sender, target, target);
    let id = compute_message_id(chat, sender, original);
    if let Some(existing) = data.messages.iter_mut().find(|m| m.id == id) {
        existing.body = None;
        existing.attachments.clear();
        existing.deleted = true;
    } else {
        data.next_sequence = data.next_sequence.saturating_add(1);
        data.messages.push(StoredMessage {
            sequence: data.next_sequence,
            id,
            chat: chat.to_owned(),
            sender: sender.to_owned(),
            timestamp: original,
            body: None,
            attachments: Vec::new(),
            deleted: true,
            revision: original,
        });
    }
}

fn apply_delete_for_me(
    data: &mut PersistedStore,
    account: &SignalAccount,
    deletes: &Value,
) -> bool {
    let mut changed = false;
    let chat_for = |conv: &Value| -> Option<String> {
        let kind = conv.get("kind").and_then(Value::as_str)?;
        if kind != "contact" && kind != "group" {
            return None;
        }
        let id = first_non_empty_str(conv, &["id"])?;
        let normalized = if kind == "contact" {
            canonical_addr(account, id)
        } else {
            id.to_owned()
        };
        Some(format!("{kind}:{normalized}"))
    };
    let addr_of = |m: &Value| -> Option<(String, i64)> {
        let author = first_non_empty_str(m, &["author"])?;
        let ts = first_positive_ts(m, &["sentTimestamp"])?;
        Some((canonical_addr(account, author), ts))
    };

    if let Some(groups) = deletes.get("messageDeletes").and_then(Value::as_array) {
        for g in groups {
            let Some(chat) = g.get("conversation").and_then(&chat_for) else {
                continue;
            };
            if let Some(msgs) = g.get("messages").and_then(Value::as_array) {
                for m in msgs {
                    if let Some((sender, ts)) = addr_of(m) {
                        tombstone(data, &chat, &sender, ts);
                        changed = true;
                    }
                }
            }
        }
    }

    if let Some(att_dels) = deletes.get("attachmentDeletes").and_then(Value::as_array) {
        for del in att_dels {
            let Some(chat) = del.get("conversation").and_then(&chat_for) else {
                continue;
            };
            let Some((sender, ts)) = del.get("targetMessage").and_then(&addr_of) else {
                continue;
            };
            let original = link_revision(data, &chat, &sender, ts, ts);
            data.attachment_redactions
                .insert(rev_key(&chat, &sender, original));
            let id = compute_message_id(&chat, &sender, original);
            if let Some(row) = data.messages.iter_mut().find(|m| m.id == id) {
                row.attachments.clear();
            }
            changed = true;
        }
    }

    if let Some(conv_dels) = deletes.get("conversationDeletes").and_then(Value::as_array) {
        for del in conv_dels {
            let Some(chat) = del.get("conversation").and_then(&chat_for) else {
                continue;
            };
            if del.get("isFullDelete").and_then(Value::as_bool).is_none() {
                continue;
            }
            let mut cutoff_seq = 0u64;
            for field in ["mostRecentMessages", "mostRecentNonExpiringMessages"] {
                if let Some(anchors) = del.get(field).and_then(Value::as_array) {
                    for anchor in anchors {
                        let Some((sender, ts)) = addr_of(anchor) else {
                            continue;
                        };
                        let original = resolve_original(data, &chat, &sender, ts);
                        if !data
                            .observations
                            .contains(&rev_key(&chat, &sender, original))
                        {
                            continue;
                        }
                        let id = compute_message_id(&chat, &sender, original);
                        if let Some(row) = data.messages.iter().find(|m| m.id == id) {
                            cutoff_seq = cutoff_seq.max(row.sequence);
                        }
                    }
                }
            }
            if cutoff_seq > 0 {
                for row in data.messages.iter_mut() {
                    if row.chat == chat && row.sequence <= cutoff_seq {
                        row.body = None;
                        row.attachments.clear();
                        row.deleted = true;
                    }
                }
                changed = true;
            }
        }
    }

    changed
}

fn persist_atomic(path: &Path, store: &PersistedStore) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| CoreError::unavailable("signal_store_io", e.to_string()))?;
    }
    let bytes = serde_json::to_vec(store)
        .map_err(|e| CoreError::unavailable("signal_store_serialize", e.to_string()))?;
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
        return Err(CoreError::unavailable("signal_store_io", err.to_string()));
    }

    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(CoreError::unavailable("signal_store_io", err.to_string()));
    }

    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_account() -> SignalAccount {
        SignalAccount {
            aci: "self-aci-1111".to_owned(),
            number: Some("+15550001111".to_owned()),
        }
    }

    #[test]
    fn collects_ordinary_messages_edits_deletes_and_excludes_ephemeral() {
        let td = tempfile::tempdir().unwrap();
        let store = SignalStore::open(td.path()).unwrap();
        let acct = test_account();
        store.bind(&acct).unwrap();

        assert!(
            store
                .bind(&SignalAccount {
                    aci: "other-aci-9999".to_owned(),
                    number: None,
                })
                .is_err()
        );

        let ev1 = store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": "alice-aci",
                    "sourceNumber": "+15552223333",
                    "dataMessage": {
                        "timestamp": 1700000001000i64,
                        "message": "Hello from Alice",
                        "attachments": [{"id": "att-1", "contentType": "text/plain", "filename": "note.txt", "size": 12}]
                    }
                }
            }))
            .unwrap()
            .expect("incoming ordinary message emits wake event");
        assert_eq!(ev1.resource_id, "contact:alice-aci");
        assert_eq!(ev1.actor, "alice-aci");
        assert_eq!(ev1.actor_aliases, vec!["+15552223333".to_owned()]);
        assert_eq!(ev1.text, "Hello from Alice");

        // Edit updates stored text in-place and does NOT emit another wake event
        let ev_edit = store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": "alice-aci",
                    "editMessage": {
                        "targetSentTimestamp": 1700000001000i64,
                        "dataMessage": {
                            "timestamp": 1700000002000i64,
                            "message": "Hello edited"
                        }
                    }
                }
            }))
            .unwrap();
        assert!(ev_edit.is_none());

        // Own outgoing sync message is stored for history, does NOT emit wake event
        let ev_self = store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": "self-aci-1111",
                    "syncMessage": {
                        "sentMessage": {
                            "destinationUuid": "alice-aci",
                            "timestamp": 1700000003000i64,
                            "message": "My reply"
                        }
                    }
                }
            }))
            .unwrap();
        assert!(ev_self.is_none());

        // Self-originated dataMessage (Note-to-Self with notifySelf) must NEVER wake routines
        let ev_note_aci = store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": "self-aci-1111",
                    "dataMessage": {
                        "timestamp": 1700000003500i64,
                        "message": "Note to self by ACI"
                    }
                }
            }))
            .unwrap();
        assert!(ev_note_aci.is_none());
        let ev_note_phone = store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": null,
                    "sourceNumber": "+15550001111",
                    "dataMessage": {
                        "timestamp": 1700000003600i64,
                        "message": "Note to self by phone"
                    }
                }
            }))
            .unwrap();
        assert!(ev_note_phone.is_none());

        // Disappearing and view-once messages are excluded and never wake
        assert!(
            store
                .capture(&json!({
                    "account": "+15550001111",
                    "envelope": {
                        "sourceUuid": "alice-aci",
                        "dataMessage": {
                            "timestamp": 1700000004000i64,
                            "message": "Secret expiring",
                            "expiresInSeconds": 60
                        }
                    }
                }))
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .capture(&json!({
                    "account": "+15550001111",
                    "envelope": {
                        "sourceUuid": "alice-aci",
                        "dataMessage": {
                            "timestamp": 1700000005000i64,
                            "message": "View once",
                            "viewOnce": true
                        }
                    }
                }))
                .unwrap()
                .is_none()
        );

        let listed = store.list(None, None, None, Some(10)).unwrap();
        let msgs = listed["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 4);

        // Remote delete tombstones Alice's message
        store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": "alice-aci",
                    "dataMessage": {
                        "timestamp": 1700000006000i64,
                        "remoteDelete": { "timestamp": 1700000001000i64 }
                    }
                }
            }))
            .unwrap();
        let after_del = store.list(None, None, None, Some(10)).unwrap();
        assert_eq!(after_del["messages"].as_array().unwrap().len(), 3);
        assert!(store.attachment(&ev1.message_id, "att-1").is_err());
    }

    #[test]
    fn handles_realistic_signal_cli_jackson_explicit_null_fields() {
        let td = tempfile::tempdir().unwrap();
        let store = SignalStore::open(td.path()).unwrap();
        store.bind(&test_account()).unwrap();

        // 1. Incoming with sourceUuid: null, sourceNumber: "+15553334444"
        let ev = store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "source": "+15553334444",
                    "sourceNumber": "+15553334444",
                    "sourceUuid": null,
                    "syncMessage": null,
                    "editMessage": null,
                    "dataMessage": {
                        "timestamp": 1700001000000i64,
                        "message": "Jackson null incoming",
                        "groupInfo": null,
                        "remoteDelete": null,
                        "adminDelete": null,
                        "expiresInSeconds": 0,
                        "viewOnce": false,
                        "attachments": []
                    }
                }
            }))
            .unwrap()
            .expect("incoming with null sourceUuid must fall back to sourceNumber");
        assert_eq!(ev.resource_id, "contact:+15553334444");
        assert_eq!(ev.actor, "+15553334444");

        // 2. Sync sentMessage with destinationUuid: null -> must file under contact:+15553334444, NOT Note-to-Self
        store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": "self-aci-1111",
                    "sourceNumber": "+15550001111",
                    "dataMessage": null,
                    "syncMessage": {
                        "deleteForMe": null,
                        "sentMessage": {
                            "destinationUuid": null,
                            "destinationNumber": "+15553334444",
                            "destination": "+15553334444",
                            "editMessage": null,
                            "groupInfo": null,
                            "timestamp": 1700001001000i64,
                            "message": "Synced reply"
                        }
                    }
                }
            }))
            .unwrap();
        let chat_msgs = store
            .list(Some("contact:+15553334444"), None, None, Some(10))
            .unwrap();
        assert_eq!(chat_msgs["messages"].as_array().unwrap().len(), 2);

        // 3. Edit with explicit nulls
        store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": null,
                    "sourceNumber": "+15553334444",
                    "syncMessage": null,
                    "dataMessage": null,
                    "editMessage": {
                        "targetSentTimestamp": 1700001000000i64,
                        "dataMessage": {
                            "timestamp": 1700001002000i64,
                            "message": "Jackson null edited"
                        }
                    }
                }
            }))
            .unwrap();
        let after_edit = store
            .list(Some("contact:+15553334444"), Some("edited"), None, Some(10))
            .unwrap();
        assert_eq!(after_edit["messages"].as_array().unwrap().len(), 1);
        assert_eq!(after_edit["messages"][0]["edited"], json!(true));

        // 4. Remote delete with timestamp: null, targetSentTimestamp: 1700001000000
        store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": null,
                    "sourceNumber": "+15553334444",
                    "syncMessage": null,
                    "editMessage": null,
                    "dataMessage": {
                        "timestamp": 1700001003000i64,
                        "message": null,
                        "remoteDelete": {
                            "timestamp": null,
                            "targetSentTimestamp": 1700001000000i64
                        }
                    }
                }
            }))
            .unwrap();
        let after_rd = store
            .list(Some("contact:+15553334444"), None, None, Some(10))
            .unwrap();
        assert_eq!(after_rd["messages"].as_array().unwrap().len(), 1);
        assert_eq!(after_rd["messages"][0]["body"], json!("Synced reply"));

        // 5. Group adminDelete with targetAuthorUuid: null & targetTimestamp: null
        store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": null,
                    "sourceNumber": "+15553334444",
                    "dataMessage": {
                        "timestamp": 1700001004000i64,
                        "groupInfo": { "groupId": "grp-null==" },
                        "message": "Group msg"
                    }
                }
            }))
            .unwrap();
        store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": "admin-aci",
                    "dataMessage": {
                        "timestamp": 1700001005000i64,
                        "groupInfo": { "groupId": "grp-null==" },
                        "adminDelete": {
                            "targetAuthorUuid": null,
                            "targetAuthorNumber": "+15553334444",
                            "targetTimestamp": null,
                            "targetSentTimestamp": 1700001004000i64
                        }
                    }
                }
            }))
            .unwrap();
        let after_ad = store
            .list(Some("group:grp-null=="), None, None, Some(10))
            .unwrap();
        assert_eq!(after_ad["messages"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn send_ledger_persists_unknown_before_rpc_and_rejects_payload_mismatch() {
        let td = tempfile::tempdir().unwrap();
        let store = SignalStore::open(td.path()).unwrap();
        let fp1 = sha256_hex(b"payload-1");
        let fp2 = sha256_hex(b"payload-2");

        let started = store.begin_send("req-12345678", &fp1).unwrap();
        assert!(!started.existing);
        assert_eq!(started.state, "unknown");

        let reopened = SignalStore::open(td.path()).unwrap();
        let inspected = reopened
            .previous_send("req-12345678", &fp1)
            .unwrap()
            .unwrap();
        assert!(inspected.existing);
        assert_eq!(inspected.state, "unknown");
        assert!(inspected.result.is_none());

        assert!(reopened.previous_send("req-12345678", &fp2).is_err());

        reopened
            .finish_send("req-12345678", json!({"timestamp": 12345}))
            .unwrap();
        let done = SignalStore::open(td.path())
            .unwrap()
            .previous_send("req-12345678", &fp1)
            .unwrap()
            .unwrap();
        assert!(done.existing);
        assert_eq!(done.state, "sent");
        assert_eq!(done.result, Some(json!({"timestamp": 12345})));
    }

    #[cfg(unix)]
    #[test]
    fn readonly_dir_prevents_memory_divergence_and_cleans_tmp_files() {
        use std::os::unix::fs::PermissionsExt;

        let td = tempfile::tempdir().unwrap();
        let store = SignalStore::open(td.path()).unwrap();
        let fp = sha256_hex(b"payload-ro");

        fs::set_permissions(td.path(), fs::Permissions::from_mode(0o500)).unwrap();
        assert!(store.begin_send("req-ro-12345", &fp).is_err());
        assert!(store.bind(&test_account()).is_err());
        // Memory MUST NOT claim req-ro-12345 exists as unknown or identity is bound!
        assert!(store.previous_send("req-ro-12345", &fp).unwrap().is_none());
        assert!(!store.has_bound_identity());

        fs::set_permissions(td.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let leftovers: Vec<_> = fs::read_dir(td.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty());

        // Now succeeds cleanly
        let ok = store.begin_send("req-ro-12345", &fp).unwrap();
        assert!(!ok.existing);
        assert_eq!(ok.state, "unknown");
    }

    #[tokio::test]
    async fn interleaved_send_and_bind_between_stage_and_commit_are_never_lost() {
        use std::sync::Arc;
        use tokio::sync::Barrier;

        let td = tempfile::tempdir().unwrap();
        let store = Arc::new(SignalStore::open(td.path()).unwrap());
        store
            .bind_async(&SignalAccount {
                aci: "self-aci-1".to_owned(),
                number: None,
            })
            .await
            .unwrap();

        // Also exercises explicit `"result": null` fallback to top-level `params`.
        let receive_params = json!({
            "result": null,
            "account": "self-aci-1",
            "envelope": {
                "sourceUuid": "peer-aci-99",
                "sourceNumber": "+15559990000",
                "dataMessage": {
                    "timestamp": 1700009000000i64,
                    "message": "Arrived concurrently with send_message"
                }
            }
        });

        let fp1 = sha256_hex(b"interleaved-send-1");
        let fp2 = sha256_hex(b"interleaved-send-2");
        let staged_barrier = Arc::new(Barrier::new(2));
        let mutated_barrier = Arc::new(Barrier::new(2));

        let s_capture = Arc::clone(&store);
        let b1 = Arc::clone(&staged_barrier);
        let b2 = Arc::clone(&mutated_barrier);
        let params_clone = receive_params.clone();
        let capture_task = tokio::spawn(async move {
            let staged = s_capture
                .stage_capture(&params_clone)
                .unwrap()
                .expect("explicit result:null envelope must stage");
            assert!(staged.changed);
            assert!(staged.incoming.is_some());
            // Pause right between `stage_capture` and `commit_capture_async`
            b1.wait().await;
            b2.wait().await;
            s_capture.commit_capture_async(&params_clone).await.unwrap();
        });

        let s_mut = Arc::clone(&store);
        let fp1_c = fp1.clone();
        let fp2_c = fp2.clone();
        let mutate_task = tokio::spawn(async move {
            staged_barrier.wait().await;
            let b_one = s_mut
                .begin_send_async("req-interleave-1", &fp1_c)
                .await
                .unwrap();
            assert!(!b_one.existing);
            s_mut
                .finish_send_async("req-interleave-1", json!({"timestamp": 999001}))
                .await
                .unwrap();
            let b_two = s_mut
                .begin_send_async("req-interleave-2", &fp2_c)
                .await
                .unwrap();
            assert!(!b_two.existing);
            // Interleaved bind_async updates the same ACI's phone number
            s_mut
                .bind_async(&SignalAccount {
                    aci: "self-aci-1".to_owned(),
                    number: Some("+15550001111".to_owned()),
                })
                .await
                .unwrap();
            mutated_barrier.wait().await;
        });

        capture_task.await.unwrap();
        mutate_task.await.unwrap();

        // In-memory state must retain the incoming message, BOTH sends, and the bound phone number
        let msgs = store
            .list(Some("contact:peer-aci-99"), None, None, Some(10))
            .unwrap();
        assert_eq!(msgs["messages"].as_array().unwrap().len(), 1);
        let retry1 = store
            .begin_send_async("req-interleave-1", &fp1)
            .await
            .unwrap();
        assert!(retry1.existing);
        assert_eq!(retry1.state, "sent");
        let retry2 = store
            .begin_send_async("req-interleave-2", &fp2)
            .await
            .unwrap();
        assert!(retry2.existing);
        assert_eq!(retry2.state, "unknown");

        // Reopen from store.json on disk to prove nothing was lost on disk either
        let reopened = SignalStore::open(td.path()).unwrap();
        assert_eq!(
            reopened
                .list(Some("contact:peer-aci-99"), None, None, Some(10))
                .unwrap()["messages"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let disk1 = reopened
            .previous_send("req-interleave-1", &fp1)
            .unwrap()
            .expect("req-interleave-1 must persist on disk");
        assert!(disk1.existing);
        assert_eq!(disk1.state, "sent");
        assert_eq!(disk1.result, Some(json!({"timestamp": 999001})));
        let disk2 = reopened
            .previous_send("req-interleave-2", &fp2)
            .unwrap()
            .expect("req-interleave-2 must persist on disk");
        assert!(disk2.existing);
        assert_eq!(disk2.state, "unknown");

        // Verify bind_async phone number survived on disk
        let raw_disk: Value =
            serde_json::from_str(&fs::read_to_string(td.path().join("store.json")).unwrap())
                .unwrap();
        assert_eq!(raw_disk["identity"]["number"], json!("+15550001111"));
    }
}
