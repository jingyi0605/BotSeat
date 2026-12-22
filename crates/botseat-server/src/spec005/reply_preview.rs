//! In-process `< 50 ms` reply preview broker for `directTextReply` streaming (`FP-030`).
//! Supports 8,000-char truncation, streaming silent-reply prefix holdback, retraction on
//! stop/error/truncation, and `GET /api/v0/channels/:id/reply-preview?after=<rev>` long-poll.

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
pub struct ReplyPreviewSnapshot {
    pub channel_id: Uuid,
    pub revision: u64,
    pub active: bool,
    pub client_id: Option<String>,
    pub bot_id: Option<Uuid>,
    pub text: String,
    pub retracted: bool,
    pub updated_at: DateTime<Utc>,
}

struct ChannelPreviewEntry {
    snapshot: ReplyPreviewSnapshot,
    tx: broadcast::Sender<ReplyPreviewSnapshot>,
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

    /// Publish an incremental direct-text preview for `channel_id`.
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
        let truncated = truncate_reply_preview(accumulated_text);
        let mut guard = self.channels.lock().unwrap();
        let entry = guard.entry(channel_id).or_insert_with(|| {
            let (tx, _) = broadcast::channel(32);
            ChannelPreviewEntry {
                snapshot: ReplyPreviewSnapshot {
                    channel_id,
                    revision: 0,
                    active: false,
                    client_id: None,
                    bot_id: None,
                    text: String::new(),
                    retracted: false,
                    updated_at: Utc::now(),
                },
                tx,
            }
        });
        entry.snapshot.revision += 1;
        entry.snapshot.active = true;
        entry.snapshot.client_id = Some(client_id);
        entry.snapshot.bot_id = Some(bot_id);
        entry.snapshot.text = truncated;
        entry.snapshot.retracted = false;
        entry.snapshot.updated_at = Utc::now();
        let snap = entry.snapshot.clone();
        let _ = entry.tx.send(snap.clone());
        Some(snap)
    }

    /// Retract an unfinished preview on user stop, provider error, length truncation, or silent completion.
    pub fn retract(&self, channel_id: Uuid, client_id: Option<&str>) -> ReplyPreviewSnapshot {
        let mut guard = self.channels.lock().unwrap();
        let entry = guard.entry(channel_id).or_insert_with(|| {
            let (tx, _) = broadcast::channel(32);
            ChannelPreviewEntry {
                snapshot: ReplyPreviewSnapshot {
                    channel_id,
                    revision: 0,
                    active: false,
                    client_id: None,
                    bot_id: None,
                    text: String::new(),
                    retracted: false,
                    updated_at: Utc::now(),
                },
                tx,
            }
        });
        if client_id.is_none() || entry.snapshot.client_id.as_deref() == client_id {
            entry.snapshot.revision += 1;
            entry.snapshot.active = false;
            entry.snapshot.text.clear();
            entry.snapshot.retracted = true;
            entry.snapshot.updated_at = Utc::now();
            let snap = entry.snapshot.clone();
            let _ = entry.tx.send(snap.clone());
            snap
        } else {
            entry.snapshot.clone()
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
            let entry = guard.entry(channel_id).or_insert_with(|| {
                let (tx, _) = broadcast::channel(32);
                ChannelPreviewEntry {
                    snapshot: ReplyPreviewSnapshot {
                        channel_id,
                        revision: 0,
                        active: false,
                        client_id: None,
                        bot_id: None,
                        text: String::new(),
                        retracted: false,
                        updated_at: Utc::now(),
                    },
                    tx,
                }
            });
            (entry.snapshot.clone(), entry.tx.subscribe())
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
                        .map(|e| e.snapshot.clone())
                        .unwrap_or(current);
                }
                recv = rx.recv() => {
                    match recv {
                        Ok(snap) if snap.revision > after => return snap,
                        Ok(_) => continue,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            let guard = self.channels.lock().unwrap();
                            if let Some(e) = guard.get(&channel_id)
                                && e.snapshot.revision > after
                            {
                                return e.snapshot.clone();
                            }
                        }
                        Err(broadcast::error::RecvError::Closed) => return current,
                    }
                }
            }
        }
    }
}
