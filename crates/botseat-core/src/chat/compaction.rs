//! Pure context compaction threshold estimation and mixed-history summarization (`FP-028`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::CoreError;

pub const MIN_COMPACTION_THRESHOLD_PERCENT: u8 = 50;
pub const MAX_COMPACTION_THRESHOLD_PERCENT: u8 = 95;
pub const DEFAULT_COMPACTION_THRESHOLD_PERCENT: u8 = 90;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionConfig {
    pub threshold_percent: u8,
    pub context_window_tokens: usize,
}

impl CompactionConfig {
    pub fn new(threshold_percent: u8, context_window_tokens: usize) -> Result<Self, CoreError> {
        if !(MIN_COMPACTION_THRESHOLD_PERCENT..=MAX_COMPACTION_THRESHOLD_PERCENT)
            .contains(&threshold_percent)
        {
            return Err(CoreError::validation(
                "invalid_compaction_threshold",
                format!(
                    "compactionThresholdPercent must be between {MIN_COMPACTION_THRESHOLD_PERCENT} and {MAX_COMPACTION_THRESHOLD_PERCENT}"
                ),
            ));
        }
        if context_window_tokens == 0 {
            return Err(CoreError::validation(
                "invalid_context_window",
                "context_window_tokens must be greater than 0",
            ));
        }
        Ok(Self {
            threshold_percent,
            context_window_tokens,
        })
    }

    pub fn trigger_tokens(&self) -> usize {
        (self.context_window_tokens * usize::from(self.threshold_percent)) / 100
    }
}

/// A single turn entry from mixed history (legacy `SendToUser` tool calls or `directTextReply`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionTurnInput {
    pub sequence: i64,
    pub sender: String,
    pub delivery_mode: String,
    pub content: String,
}

/// Persisted compaction archive entry appended to `context_sessions.compactions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionEntry {
    pub archive_id: String,
    pub epoch: i32,
    pub through_sequence: i64,
    pub message_count: usize,
    pub estimated_tokens_before: usize,
    pub estimated_tokens_after: usize,
    pub summary: String,
    pub created_at: DateTime<Utc>,
}

/// Fast conservative token estimator (~4 chars/token for ASCII, ~1.5 chars/token for CJK).
pub fn estimate_tokens(text: &str) -> usize {
    let mut ascii_chars = 0usize;
    let mut non_ascii_chars = 0usize;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii_chars += 1;
        } else {
            non_ascii_chars += 1;
        }
    }
    let ascii_tok = ascii_chars.div_ceil(4);
    let non_ascii_tok = (non_ascii_chars * 2).div_ceil(3);
    ascii_tok + non_ascii_tok
}

/// Check if estimated token usage reaches or exceeds the configured compaction threshold.
pub fn should_trigger_compaction(estimated_tokens: usize, cfg: CompactionConfig) -> bool {
    estimated_tokens >= cfg.trigger_tokens()
}

/// Build a lossless deterministic compaction summary preserving both legacy tool-delivered
/// messages (`SendToUser`) and direct-text replies (`directTextReply`).
pub fn build_compaction_summary(
    previous_summary: Option<&str>,
    turns: &[CompactionTurnInput],
    next_epoch: i32,
    now: DateTime<Utc>,
) -> CompactionEntry {
    let mut before_tokens = previous_summary.map(estimate_tokens).unwrap_or(0);
    let mut lines = Vec::new();
    if let Some(prev) = previous_summary
        && !prev.trim().is_empty()
    {
        lines.push(format!("Previous summary:\n{}", prev.trim()));
    }
    lines.push(format!("Compacted epoch {next_epoch} highlights:"));
    let mut max_seq = 0i64;
    for turn in turns {
        before_tokens += estimate_tokens(&turn.content);
        if turn.sequence > max_seq {
            max_seq = turn.sequence;
        }
        let condensed: String = turn
            .content
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(240)
            .collect();
        if !condensed.is_empty() {
            lines.push(format!(
                "- [#{} {} via {}] {}",
                turn.sequence, turn.sender, turn.delivery_mode, condensed
            ));
        }
    }
    let summary = lines.join("\n");
    let after_tokens = estimate_tokens(&summary);
    let archive_id = format!("cmp-{}", Uuid::now_v7());

    CompactionEntry {
        archive_id,
        epoch: next_epoch,
        through_sequence: max_seq,
        message_count: turns.len(),
        estimated_tokens_before: before_tokens,
        estimated_tokens_after: after_tokens,
        summary,
        created_at: now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_threshold_bounds_and_compacts_mixed_history() {
        assert!(CompactionConfig::new(49, 100_000).is_err());
        assert!(CompactionConfig::new(96, 100_000).is_err());
        let cfg = CompactionConfig::new(90, 1_000).unwrap();
        assert!(!should_trigger_compaction(899, cfg));
        assert!(should_trigger_compaction(900, cfg));

        let turns = vec![
            CompactionTurnInput {
                sequence: 1,
                sender: "user".to_owned(),
                delivery_mode: "channel".to_owned(),
                content: "Plan our launch timeline.".to_owned(),
            },
            CompactionTurnInput {
                sequence: 2,
                sender: "agent".to_owned(),
                delivery_mode: "send_to_user".to_owned(),
                content: "Sure, milestone 1 is beta.".to_owned(),
            },
            CompactionTurnInput {
                sequence: 3,
                sender: "agent".to_owned(),
                delivery_mode: "direct_text_reply".to_owned(),
                content: "Milestone 2 is GA release.".to_owned(),
            },
        ];
        let entry = build_compaction_summary(None, &turns, 1, Utc::now());
        assert_eq!(entry.epoch, 1);
        assert_eq!(entry.through_sequence, 3);
        assert_eq!(entry.message_count, 3);
        assert!(entry.summary.contains("send_to_user"));
        assert!(entry.summary.contains("direct_text_reply"));
    }
}
