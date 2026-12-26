//! Periodic (10 min) & hangup silent voice digest service (`LiveVoiceDigestService`, `FP-070`):
//! - Cursor-deduplicated idempotency keys `voice-digest:<digestId>:<cursor>`
//! - Enqueues `voice-digest-silent` jobs with 3x exponential backoff retry
//! - Bounded 32-entry in-memory dead-letter queue on terminal enqueue failure
//! - Strictly privacy-safe logging (zero transcript plaintext in logs!).

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::enums::JobQueueName;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::EnqueueJob;
use botseat_db::JobQueueRepo;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::Mutex;
use uuid::Uuid;

pub const VOICE_DIGEST_INTERVAL_SECS: u64 = 600; // 10 minutes
pub const VOICE_DIGEST_DLQ_MAX_ENTRIES: usize = 32;
pub const VOICE_DIGEST_MAX_RETRIES: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceTimelineEntry {
    pub kind: String, // "user" | "assistant" | "screen" | "task"
    pub text: String,
    pub ts_ms: i64,
}

#[derive(Debug, Clone)]
pub struct VoiceDigestDeadLetter {
    pub digest_id: String,
    pub cursor: usize,
    pub entry_count: usize,
    pub error_code: String,
}

/// Pluggable sink for enqueuing `voice-digest-silent` jobs (PG17 `job_queue` in production,
/// injectable failure mock in tests).
#[async_trait]
pub trait VoiceDigestQueueSink: Send + Sync {
    async fn enqueue_digest(
        &self,
        idempotency_key: &str,
        bot_id: Uuid,
        channel_id: Uuid,
        session_id: Uuid,
        entries: &[VoiceTimelineEntry],
    ) -> Result<(), String>;
}

/// Real PG17 `job_queue` implementation for `voice-digest-silent`.
pub struct PgVoiceDigestQueueSink {
    pool: PgPool,
}

impl PgVoiceDigestQueueSink {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

const VOICE_DIGEST_SUMMARY_MAX_CHARS: usize = 2_000;
const VOICE_DIGEST_TRANSCRIPT_MAX_CHARS: usize = 16_000;

fn truncate_chars_head(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn truncate_chars_tail(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        return s.to_owned();
    }
    s.chars().skip(total - max_chars).collect()
}

fn matches_fact_hint(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "喜欢", "偏好", "记住", "我是", "希望", "习惯", "prefer", "remember", "my ",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn matches_followup_hint(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["将", "稍后", "待办", "会", "will", "follow up"]
        .iter()
        .any(|kw| lower.contains(kw))
}

/// Build OutcomeGo-parity structured summary (`Discussion`, `Facts and preferences`,
/// `Screen actions`, `Background tasks`, `Follow up`) capped at 2,000 characters.
pub fn summarize_voice_entries(entries: &[VoiceTimelineEntry]) -> String {
    let take = |kind: &str, pred: fn(&str) -> bool| -> String {
        let joined = entries
            .iter()
            .filter(|item| item.kind == kind && pred(&item.text))
            .map(|item| truncate_chars_head(item.text.trim(), 360))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
        truncate_chars_tail(&joined, 360)
    };
    let all = |_: &str| true;
    let combined = [
        format!("Discussion: {}", take("user", all)),
        format!("Facts and preferences: {}", take("user", matches_fact_hint)),
        format!("Screen actions: {}", take("screen", all)),
        format!("Background tasks: {}", take("task", all)),
        format!("Follow up: {}", take("assistant", matches_followup_hint)),
    ]
    .join("\n");
    truncate_chars_head(&combined, VOICE_DIGEST_SUMMARY_MAX_CHARS)
}

/// Build OutcomeGo-parity `<voice_call_record>` silent digest prompt so the bot absorbs
/// its own live voice conversation directly into its context and updates durable memory.
pub fn format_voice_digest_prompt(entries: &[VoiceTimelineEntry]) -> (String, String, String) {
    let summary = summarize_voice_entries(entries);
    let raw_transcript = entries
        .iter()
        .filter(|item| !item.text.trim().is_empty())
        .map(|item| {
            format!(
                "{}: {}",
                item.kind,
                truncate_chars_head(item.text.trim(), 1200)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let transcript = truncate_chars_tail(&raw_transcript, VOICE_DIGEST_TRANSCRIPT_MAX_CHARS);
    let prompt = [
        "<voice_call_record>",
        "This is YOUR OWN live voice conversation directly with the user (you spoke with them in realtime voice mode, NOT another assistant).",
        "In the transcript below, 'assistant:' is YOUR own spoken reply during the call. Remember everything discussed and done here as your own recent conversation with the user so you can continue seamlessly in text or voice.",
        "For this silent digest turn only: absorb this context and call UpdateMemory if any durable fact/preference is worth saving, then output only (pass). Do not reply to the user or re-execute past requests.",
        &summary,
        &transcript,
        "</voice_call_record>",
    ]
    .join("\n");
    (prompt, summary, transcript)
}

#[async_trait]
impl VoiceDigestQueueSink for PgVoiceDigestQueueSink {
    async fn enqueue_digest(
        &self,
        idempotency_key: &str,
        bot_id: Uuid,
        channel_id: Uuid,
        session_id: Uuid,
        entries: &[VoiceTimelineEntry],
    ) -> Result<(), String> {
        let (prompt, summary, transcript) = format_voice_digest_prompt(entries);
        let queue = JobQueueRepo::new(self.pool.clone());
        let mut job = EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "kind": "voice_digest_silent",
                "requestSource": "voice-digest-silent",
                "botId": bot_id,
                "channelId": channel_id,
                "sessionId": session_id,
                "idempotencyKey": idempotency_key,
                "prompt": prompt,
                "replacePrompt": true,
                "summary": summary,
                "transcript": transcript,
                "entries": entries,
            }),
        );
        job.dedupe_key = Some(idempotency_key.to_owned());
        job.priority = 1;
        job.max_attempts = 3;
        queue
            .enqueue(&job)
            .await
            .map(|_| ())
            .map_err(|e| format!("digest_enqueue_failed:{e}"))
    }
}

struct DigestState {
    digest_id: String,
    entries: Vec<VoiceTimelineEntry>,
    flushed_cursor: usize,
    dlq: VecDeque<VoiceDigestDeadLetter>,
}

pub struct LiveVoiceDigestService {
    bot_id: Uuid,
    channel_id: Uuid,
    session_id: Uuid,
    sink: Arc<dyn VoiceDigestQueueSink>,
    state: Mutex<DigestState>,
    base_retry_delay_ms: u64,
    interval: Duration,
}

impl LiveVoiceDigestService {
    pub fn new(
        bot_id: Uuid,
        channel_id: Uuid,
        session_id: Uuid,
        sink: Arc<dyn VoiceDigestQueueSink>,
    ) -> Self {
        let interval_secs = std::env::var("VOICE_DIGEST_INTERVAL_SECS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(VOICE_DIGEST_INTERVAL_SECS);
        Self {
            bot_id,
            channel_id,
            session_id,
            sink,
            state: Mutex::new(DigestState {
                digest_id: new_uuid_v7().to_string(),
                entries: Vec::new(),
                flushed_cursor: 0,
                dlq: VecDeque::with_capacity(VOICE_DIGEST_DLQ_MAX_ENTRIES),
            }),
            base_retry_delay_ms: 50,
            interval: Duration::from_secs(interval_secs),
        }
    }

    pub fn with_base_retry_delay_ms(mut self, ms: u64) -> Self {
        self.base_retry_delay_ms = ms;
        self
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval.max(Duration::from_millis(20));
        self
    }

    pub fn interval(&self) -> Duration {
        self.interval
    }

    pub async fn record(&self, kind: &str, text: impl Into<String>) {
        let txt = text.into();
        if txt.trim().is_empty() {
            return;
        }
        let mut st = self.state.lock().await;
        st.entries.push(VoiceTimelineEntry {
            kind: kind.to_owned(),
            text: txt,
            ts_ms: chrono::Utc::now().timestamp_millis(),
        });
    }

    /// Flush all unflushed timeline entries since `flushed_cursor` using idempotent key
    /// `voice-digest:<digestId>:<cursor>` with 3x exponential backoff and bounded 32-entry DLQ.
    pub async fn flush(&self) -> bool {
        let (digest_id, cursor, batch) = {
            let st = self.state.lock().await;
            if st.flushed_cursor >= st.entries.len() {
                return true;
            }
            (
                st.digest_id.clone(),
                st.entries.len(),
                st.entries[st.flushed_cursor..].to_vec(),
            )
        };

        let key = format!("voice-digest:{digest_id}:{cursor}");
        let mut last_err = String::new();

        for attempt in 0..VOICE_DIGEST_MAX_RETRIES {
            match self
                .sink
                .enqueue_digest(&key, self.bot_id, self.channel_id, self.session_id, &batch)
                .await
            {
                Ok(()) => {
                    let mut st = self.state.lock().await;
                    st.flushed_cursor = st.flushed_cursor.max(cursor);
                    tracing::info!(
                        session_id = %self.session_id,
                        cursor,
                        entry_count = batch.len(),
                        "Enqueued voice-digest-silent batch"
                    );
                    return true;
                }
                Err(err) => {
                    last_err = err;
                    if attempt + 1 < VOICE_DIGEST_MAX_RETRIES {
                        let backoff = self.base_retry_delay_ms.saturating_mul(1u64 << attempt);
                        tokio::time::sleep(Duration::from_millis(backoff)).await;
                    }
                }
            }
        }

        // Terminal failure: push metadata-only record to bounded 32-entry DLQ (NEVER log transcript!)
        let mut st = self.state.lock().await;
        if st.dlq.len() >= VOICE_DIGEST_DLQ_MAX_ENTRIES {
            st.dlq.pop_front();
        }
        st.dlq.push_back(VoiceDigestDeadLetter {
            digest_id,
            cursor,
            entry_count: batch.len(),
            error_code: "digest_enqueue_failed".to_owned(),
        });
        tracing::warn!(
            session_id = %self.session_id,
            cursor,
            dlq_len = st.dlq.len(),
            reason_code = "digest_enqueue_failed",
            "voice-digest-silent moved to in-memory DLQ after retries"
        );
        let _ = last_err;
        false
    }

    pub async fn dlq_len(&self) -> usize {
        self.state.lock().await.dlq.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_digest_prompt_formats_summary_and_transcript_for_bot_context() {
        let entries = vec![
            VoiceTimelineEntry {
                kind: "user".to_owned(),
                text: "记住我偏好每天早上九点收早报".to_owned(),
                ts_ms: 1_000,
            },
            VoiceTimelineEntry {
                kind: "assistant".to_owned(),
                text: "好的，我稍后会把早报时间调到九点。".to_owned(),
                ts_ms: 2_000,
            },
        ];
        let (prompt, summary, transcript) = format_voice_digest_prompt(&entries);
        assert!(summary.contains("Discussion: 记住我偏好每天早上九点收早报"));
        assert!(summary.contains("Facts and preferences: 记住我偏好每天早上九点收早报"));
        assert!(summary.contains("Follow up: 好的，我稍后会把早报时间调到九点。"));
        assert!(transcript.contains("user: 记住我偏好每天早上九点收早报"));
        assert!(transcript.contains("assistant: 好的，我稍后会把早报时间调到九点。"));
        assert!(prompt.contains("<voice_call_record>"));
        assert!(prompt.contains("UpdateMemory"));
        assert!(prompt.contains("</voice_call_record>"));
    }
}
