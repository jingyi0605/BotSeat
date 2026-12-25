//! Crash-safe pure-Rust local persistence for the Signal connector (`Spec 010.7`).
//!
//! Stores per-account identity binding, collected ordinary messages (excluding disappearing and
//! view-once items), edit revision chains, deletion tombstones, attachment redactions, and an
//! fsynced idempotent send ledger in `<state_dir>/store.json` (`0600`, atomic rename).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use botseat_core::{CoreError, sha256_hex};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::connectors::signal::inbound_events::{IncomingSignalEvent, SIGNAL_EVENT_MAX_TEXT_CHARS};

const MAX_IDENTIFIER_LEN: usize = 512;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentLookup {
    pub chat: String,
    pub sender: String,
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

    /// Bind this local store permanently to a single Signal ACI; refuse cross-account reuse.
    pub fn bind(&self, account: &SignalAccount) -> Result<(), CoreError> {
        let mut guard = self.inner.lock().expect("signal store mutex");
        if let Some(ref existing) = guard.data.identity
            && existing.aci != account.aci
        {
            return Err(CoreError::conflict(
                "signal_account_mismatch",
                "This state directory already belongs to a different Signal account. Remove it or create a new connection.",
            ));
        }
        guard.data.identity = Some(account.clone());
        guard.active_account = Some(account.clone());
        persist_atomic(&guard.path, &guard.data)
    }

    /// Process a `signal-cli` `receive` notification.
    /// Persists ordinary messages, edits, and deletions, and returns `Some(IncomingSignalEvent)`
    /// ONLY for newly received ordinary incoming messages from other senders.
    pub fn capture(&self, params: &Value) -> Result<Option<IncomingSignalEvent>, CoreError> {
        let mut guard = self.inner.lock().expect("signal store mutex");
        let Some(account) = guard.active_account.clone() else {
            return Ok(None);
        };
        let value = params.get("result").unwrap_or(params);
        let acct_str = value.get("account").and_then(Value::as_str);
        if !matches_account(acct_str, &account) {
            return Ok(None);
        }
        let Some(envelope) = value.get("envelope") else {
            return Ok(None);
        };
        let (changed, incoming) = capture_envelope(&mut guard.data, &account, envelope);
        if changed {
            persist_atomic(&guard.path, &guard.data)?;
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
                "limit must be 1..=100 and before must be a positive integer cursor",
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
            "historyScope": "Ordinary messages collected while connected. Disappearing and view-once messages are excluded. Delivered deletions update collected copies; search is literal and case-sensitive.",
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
                "Attachment is not available in this account's collected messages.",
            ));
        };
        if !row.attachments.iter().any(|a| a.id == attachment_id) {
            return Err(CoreError::not_found(
                "signal_attachment_unavailable",
                "Attachment is not available in this account's collected messages.",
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

    /// Atomically record `state = "unknown"` on disk BEFORE transmitting `send` to `signal-cli`.
    /// If `request_id` already exists with matching payload, returns `existing: true`.
    pub fn begin_send(
        &self,
        request_id: &str,
        payload_fingerprint: &str,
    ) -> Result<SendOutcome, CoreError> {
        let mut guard = self.inner.lock().expect("signal store mutex");
        if let Some(prev) = check_existing_send(&guard.data, request_id, payload_fingerprint)? {
            return Ok(prev);
        }
        guard.data.sends.insert(
            request_id.to_owned(),
            SendLedgerEntry {
                fingerprint: payload_fingerprint.to_owned(),
                state: "unknown".to_owned(),
                result: None,
            },
        );
        persist_atomic(&guard.path, &guard.data)?;
        Ok(SendOutcome {
            existing: false,
            state: "unknown".to_owned(),
            result: None,
        })
    }

    /// Mark an in-flight `request_id` as durably `"sent"` with its RPC result.
    pub fn finish_send(&self, request_id: &str, result: Value) -> Result<(), CoreError> {
        let mut guard = self.inner.lock().expect("signal store mutex");
        if let Some(entry) = guard.data.sends.get_mut(request_id) {
            entry.state = "sent".to_owned();
            entry.result = Some(result);
            persist_atomic(&guard.path, &guard.data)?;
        }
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
            "This requestId was already used with different destination or message text.",
        ));
    }
    Ok(Some(SendOutcome {
        existing: true,
        state: existing.state.clone(),
        result: existing.result.clone(),
    }))
}

fn matches_account(raw: Option<&str>, account: &SignalAccount) -> bool {
    let Some(v) = raw else {
        return false;
    };
    v == account.aci || account.number.as_deref() == Some(v)
}

fn canonical_addr(account: &SignalAccount, raw: &str) -> String {
    if account.number.as_deref() == Some(raw) {
        account.aci.clone()
    } else {
        raw.to_owned()
    }
}

fn valid_ident(v: Option<&str>) -> Option<&str> {
    let s = v?;
    if !s.is_empty() && s.len() <= MAX_IDENTIFIER_LEN {
        Some(s)
    } else {
        None
    }
}

fn positive_ts(v: Option<&Value>) -> Option<i64> {
    let ts = v?.as_i64()?;
    if ts > 0 { Some(ts) } else { None }
}

pub(crate) fn compute_message_id(chat: &str, sender: &str, timestamp: i64) -> String {
    let serialized = serde_json::to_string(&json!([chat, sender, timestamp])).unwrap_or_default();
    sha256_hex(serialized.as_bytes())
}

fn rev_key(chat: &str, sender: &str, ts: i64) -> String {
    format!("{chat}\u{1f}{sender}\u{1f}{ts}")
}

fn capture_envelope(
    data: &mut PersistedStore,
    account: &SignalAccount,
    envelope: &Value,
) -> (bool, Option<IncomingSignalEvent>) {
    let mut changed = false;
    let sync = envelope.get("syncMessage").filter(|v| v.is_object());
    let source = envelope
        .get("sourceUuid")
        .or_else(|| envelope.get("sourceNumber"))
        .or_else(|| envelope.get("source"))
        .and_then(Value::as_str);

    // Reject explicitly conflicting sync source addresses at the storage boundary.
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
        .or_else(|| envelope.get("editMessage"))
        .filter(|v| v.is_object());
    let message = edit
        .and_then(|e| e.get("dataMessage"))
        .or(sent)
        .or_else(|| envelope.get("dataMessage"))
        .filter(|v| v.is_object());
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
        .and_then(|g| g.get("groupId"))
        .and_then(Value::as_str);
    let raw_destination = group_id.or_else(|| {
        if let Some(s) = sent {
            s.get("destinationUuid")
                .or_else(|| s.get("destinationNumber"))
                .or_else(|| s.get("destination"))
                .and_then(Value::as_str)
                .or(Some(account.aci.as_str()))
        } else {
            raw_sender
        }
    });
    let target_ts = edit
        .and_then(|e| positive_ts(e.get("targetSentTimestamp")))
        .or_else(|| positive_ts(msg.get("timestamp")));
    let revision_ts = if is_edit {
        positive_ts(msg.get("timestamp"))
    } else {
        target_ts
    };

    let (Some(raw_sender), Some(raw_destination), Some(target_ts), Some(revision_ts)) = (
        valid_ident(raw_sender),
        valid_ident(raw_destination),
        target_ts,
        revision_ts,
    ) else {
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
        let author = admin_del
            .get("targetAuthorUuid")
            .or_else(|| admin_del.get("targetAuthorNumber"))
            .or_else(|| admin_del.get("targetAuthor"))
            .and_then(Value::as_str);
        let del_ts = positive_ts(
            admin_del
                .get("targetTimestamp")
                .or_else(|| admin_del.get("targetSentTimestamp")),
        );
        if let (Some(author), Some(del_ts)) = (valid_ident(author), del_ts) {
            tombstone(data, &chat, &canonical_addr(account, author), del_ts);
            changed = true;
        }
        return (changed, None);
    }

    // Remote sender deletion
    if let Some(del_ts) = msg.get("remoteDelete").and_then(|rd| {
        positive_ts(
            rd.get("timestamp")
                .or_else(|| rd.get("targetSentTimestamp")),
        )
    }) {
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

    // Emit wake event ONLY for newly arrived ordinary incoming messages from other senders.
    let incoming_event = if !is_sent_by_self && !is_edit && newly_inserted {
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
            let occurred_at = DateTime::from_timestamp_millis(original_ts)
                .unwrap_or_else(Utc::now)
                .to_rfc3339();
            IncomingSignalEvent {
                id: msg_id.clone(),
                kind: "message.received".to_owned(),
                resource_id: chat,
                actor: sender,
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
        let id = valid_ident(conv.get("id").and_then(Value::as_str))?;
        let normalized = if kind == "contact" {
            canonical_addr(account, id)
        } else {
            id.to_owned()
        };
        Some(format!("{kind}:{normalized}"))
    };
    let addr_of = |m: &Value| -> Option<(String, i64)> {
        let author = valid_ident(m.get("author").and_then(Value::as_str))?;
        let ts = positive_ts(m.get("sentTimestamp"))?;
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
    {
        let mut file = fs::File::create(&tmp)
            .map_err(|e| CoreError::unavailable("signal_store_io", e.to_string()))?;
        file.write_all(&bytes)
            .map_err(|e| CoreError::unavailable("signal_store_io", e.to_string()))?;
        file.sync_all()
            .map_err(|e| CoreError::unavailable("signal_store_io", e.to_string()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, path).map_err(|e| CoreError::unavailable("signal_store_io", e.to_string()))?;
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

        // Cross-account binding is refused
        assert!(
            store
                .bind(&SignalAccount {
                    aci: "other-aci-9999".to_owned(),
                    number: None,
                })
                .is_err()
        );

        // Incoming ordinary message emits wake event
        let ev1 = store
            .capture(&json!({
                "account": "+15550001111",
                "envelope": {
                    "sourceUuid": "alice-aci",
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
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["body"], json!("My reply"));
        assert_eq!(msgs[1]["body"], json!("Hello edited"));
        assert_eq!(msgs[1]["edited"], json!(true));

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
        assert_eq!(after_del["messages"].as_array().unwrap().len(), 1);
        assert!(store.attachment(&ev1.message_id, "att-1").is_err());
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

        // Reopen store simulating crash -> outcome remains unknown and does not resend
        let reopened = SignalStore::open(td.path()).unwrap();
        let inspected = reopened
            .previous_send("req-12345678", &fp1)
            .unwrap()
            .unwrap();
        assert!(inspected.existing);
        assert_eq!(inspected.state, "unknown");
        assert!(inspected.result.is_none());

        // Different payload with same requestId is rejected
        assert!(reopened.previous_send("req-12345678", &fp2).is_err());

        // Completing send updates to sent durably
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
}
