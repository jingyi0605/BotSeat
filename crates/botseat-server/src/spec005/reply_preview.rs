//! In-process `< 50 ms` reply preview broker for `directTextReply` streaming (`FP-030` / Spec 016).
//! Stores snapshots per `(channel_id, bot_id)` with monotonically increasing per-channel revision,
//! supports 8,000-char truncation (remaining active), silent-reply prefix holdback, retraction
//! with reason, and `GET /api/v0/channels/:id/reply-preview?after=<rev>` long-poll.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use botseat_core::chat::{may_be_silent_reply_prefix, truncate_reply_preview};
use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::sync::broadcast;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BotReplyPreviewSnapshot {
    pub channel_id: Uuid,
    pub revision: u64,
    pub active: bool,
    pub client_id: Option<String>,
    pub bot_id: Uuid,
    pub run_id: Option<String>,
    pub text: String,
    pub retracted: bool,
    pub reason: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyPreviewSnapshot {
    pub channel_id: Uuid,
    pub revision: u64,
    pub active: bool,
    pub client_id: Option<String>,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<String>,
    pub text: String,
    pub retracted: bool,
    pub reason: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub previews: Vec<BotReplyPreviewSnapshot>,
}

struct ChannelPreviewEntry {
    revision: u64,
    latest_bot_id: Option<Uuid>,
    bots: HashMap<Uuid, BotReplyPreviewSnapshot>,
    tx: broadcast::Sender<ReplyPreviewSnapshot>,
}

impl ChannelPreviewEntry {
    fn new() -> Self {
        let (tx, _) = broadcast::channel(64);
        Self {
            revision: 0,
            latest_bot_id: None,
            bots: HashMap::new(),
            tx,
        }
    }

    fn build_snapshot(&self, channel_id: Uuid) -> ReplyPreviewSnapshot {
        let mut previews: Vec<BotReplyPreviewSnapshot> = self.bots.values().cloned().collect();
        previews.sort_by_key(|p| (p.revision, p.bot_id));

        if let Some(latest) = self
            .latest_bot_id
            .and_then(|id| self.bots.get(&id))
            .or_else(|| previews.last())
        {
            ReplyPreviewSnapshot {
                channel_id,
                revision: self.revision,
                active: latest.active,
                client_id: latest.client_id.clone(),
                bot_id: Some(latest.bot_id),
                run_id: latest.run_id.clone(),
                text: latest.text.clone(),
                retracted: latest.retracted,
                reason: latest.reason.clone(),
                updated_at: latest.updated_at,
                previews,
            }
        } else {
            ReplyPreviewSnapshot {
                channel_id,
                revision: self.revision,
                active: false,
                client_id: None,
                bot_id: None,
                run_id: None,
                text: String::new(),
                retracted: false,
                reason: None,
                updated_at: Utc::now(),
                previews,
            }
        }
    }
}

pub struct ReplyPreviewBroker {
    channels: Mutex<HashMap<Uuid, ChannelPreviewEntry>>,
}

impl Default for ReplyPreviewBroker {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplyPreviewBroker {
    pub fn new() -> Self {
        Self {
            channels: Mutex::new(HashMap::new()),
        }
    }

    /// Publish an incremental direct-text preview for `(channel_id, bot_id)`.
    /// Returns `None` if held back by `may_be_silent_reply_prefix` (prevents silent-note flicker).
    pub fn publish_delta(
        &self,
        channel_id: Uuid,
        bot_id: Uuid,
        assistant_id: &str,
        accumulated_text: &str,
    ) -> Option<ReplyPreviewSnapshot> {
        if may_be_silent_reply_prefix(accumulated_text) {
            return None;
        }
        let client_id = format!("text:{assistant_id}");
        let truncated = truncate_reply_preview(accumulated_text.trim_start());
        let now = Utc::now();

        let mut guard = self.channels.lock().unwrap();
        let entry = guard
            .entry(channel_id)
            .or_insert_with(ChannelPreviewEntry::new);
        entry.revision += 1;
        let rev = entry.revision;
        entry.latest_bot_id = Some(bot_id);
        entry.bots.insert(
            bot_id,
            BotReplyPreviewSnapshot {
                channel_id,
                revision: rev,
                active: true,
                client_id: Some(client_id),
                bot_id,
                run_id: Some(assistant_id.to_owned()),
                text: truncated,
                retracted: false,
                reason: None,
                updated_at: now,
            },
        );
        let snap = entry.build_snapshot(channel_id);
        let _ = entry.tx.send(snap.clone());
        Some(snap)
    }

    /// Retract a bot's unfinished preview on delivery, user stop, provider error, tool switch, or
    /// silent completion.
    pub fn retract(
        &self,
        channel_id: Uuid,
        bot_id: Uuid,
        run_id: Option<&str>,
        reason: Option<&str>,
    ) -> ReplyPreviewSnapshot {
        let now = Utc::now();
        let mut guard = self.channels.lock().unwrap();
        let entry = guard
            .entry(channel_id)
            .or_insert_with(ChannelPreviewEntry::new);

        let should_retract = match (run_id, entry.bots.get(&bot_id)) {
            (None, _) => true,
            (Some(_), None) => true,
            (Some(target), Some(existing)) => {
                if !existing.active {
                    true
                } else {
                    let normalized_run = target.strip_prefix("text:").unwrap_or(target);
                    let normalized_client = format!("text:{normalized_run}");
                    existing.run_id.as_deref() == Some(normalized_run)
                        || existing.client_id.as_deref() == Some(target)
                        || existing.client_id.as_deref() == Some(normalized_client.as_str())
                }
            }
        };

        if should_retract {
            entry.revision += 1;
            let rev = entry.revision;
            entry.latest_bot_id = Some(bot_id);

            let normalized_run = run_id.map(|r| r.strip_prefix("text:").unwrap_or(r).to_owned());
            let next_client_id = normalized_run
                .as_deref()
                .map(|r| format!("text:{r}"))
                .or_else(|| entry.bots.get(&bot_id).and_then(|b| b.client_id.clone()));
            let next_run_id =
                normalized_run.or_else(|| entry.bots.get(&bot_id).and_then(|b| b.run_id.clone()));

            entry.bots.insert(
                bot_id,
                BotReplyPreviewSnapshot {
                    channel_id,
                    revision: rev,
                    active: false,
                    client_id: next_client_id,
                    bot_id,
                    run_id: next_run_id,
                    text: String::new(),
                    retracted: true,
                    reason: reason.map(str::to_owned),
                    updated_at: now,
                },
            );
            let snap = entry.build_snapshot(channel_id);
            let _ = entry.tx.send(snap.clone());
            snap
        } else {
            entry.build_snapshot(channel_id)
        }
    }

    /// Current preview snapshot or long-poll wait until `revision > after_revision` (bounded by `timeout`).
    pub async fn wait_for_update(
        &self,
        channel_id: Uuid,
        after_revision: Option<u64>,
        timeout: Duration,
    ) -> ReplyPreviewSnapshot {
        let (current, mut rx) = {
            let mut guard = self.channels.lock().unwrap();
            let entry = guard
                .entry(channel_id)
                .or_insert_with(ChannelPreviewEntry::new);
            (entry.build_snapshot(channel_id), entry.tx.subscribe())
        };

        let Some(after) = after_revision else {
            return current;
        };
        if current.revision > after {
            return current;
        }

        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => {
                    let guard = self.channels.lock().unwrap();
                    return guard
                        .get(&channel_id)
                        .map(|e| e.build_snapshot(channel_id))
                        .unwrap_or(current);
                }
                recv = rx.recv() => {
                    match recv {
                        Ok(snap) if snap.revision > after => return snap,
                        Ok(_) => continue,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            let guard = self.channels.lock().unwrap();
                            if let Some(e) = guard.get(&channel_id)
                                && e.revision > after
                            {
                                return e.build_snapshot(channel_id);
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => return current,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use botseat_core::chat::MAX_REPLY_PREVIEW_CHARS;

    #[test]
    fn stores_independent_snapshots_per_bot_and_preserves_retract_reason() {
        let broker = ReplyPreviewBroker::new();
        let ch = Uuid::new_v4();
        let bot_a = Uuid::new_v4();
        let bot_b = Uuid::new_v4();

        let s1 = broker.publish_delta(ch, bot_a, "run-a", "Hello A").unwrap();
        assert_eq!(s1.revision, 1);
        assert_eq!(s1.previews.len(), 1);
        assert_eq!(s1.run_id.as_deref(), Some("run-a"));

        let s2 = broker.publish_delta(ch, bot_b, "run-b", "Hello B").unwrap();
        assert_eq!(s2.revision, 2);
        assert_eq!(s2.previews.len(), 2);
        assert_eq!(s2.bot_id, Some(bot_b));
        assert_eq!(s2.text, "Hello B");

        // Retract bot A with reason="stopped"; bot B remains active
        let s3 = broker.retract(ch, bot_a, Some("run-a"), Some("stopped"));
        assert_eq!(s3.revision, 3);
        assert_eq!(s3.bot_id, Some(bot_a));
        assert!(!s3.active);
        assert!(s3.retracted);
        assert_eq!(s3.reason.as_deref(), Some("stopped"));

        let b_snap = s3.previews.iter().find(|p| p.bot_id == bot_b).unwrap();
        assert!(b_snap.active);
        assert_eq!(b_snap.text, "Hello B");
    }

    #[test]
    fn truncation_over_8000_chars_keeps_snapshot_active() {
        let broker = ReplyPreviewBroker::new();
        let ch = Uuid::new_v4();
        let bot = Uuid::new_v4();
        let long_text = "x".repeat(MAX_REPLY_PREVIEW_CHARS + 500);

        let snap = broker
            .publish_delta(ch, bot, "run-long", &long_text)
            .unwrap();
        assert!(snap.active);
        assert!(!snap.retracted);
        assert_eq!(snap.text.chars().count(), MAX_REPLY_PREVIEW_CHARS);
    }

    #[test]
    fn trims_leading_whitespace_on_publish_delta() {
        let broker = ReplyPreviewBroker::new();
        let ch = Uuid::new_v4();
        let bot = Uuid::new_v4();

        let snap = broker
            .publish_delta(ch, bot, "run-trim", "\n\n  好的！")
            .unwrap();
        assert!(snap.active);
        assert_eq!(snap.text, "好的！");
    }
}
