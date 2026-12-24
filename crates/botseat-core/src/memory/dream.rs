//! Pure "dreaming" contracts (`Spec 005.2`): a reflective pass between conversations that
//! reviews recent transcripts together with long-term memory, then consolidates and prunes it.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// Most recent transcript messages a single dream may read.
pub const DREAM_MAX_MESSAGES: i64 = 400;
/// Total transcript characters handed to the model (newest messages win).
pub const DREAM_MAX_TOTAL_CHARS: usize = 24_000;
/// Per-message character cap inside the transcript excerpt.
pub const DREAM_MAX_MESSAGE_CHARS: usize = 600;
/// Dreams returned by the journal endpoint by default.
pub const DREAM_JOURNAL_LIMIT: i64 = 30;

pub const DREAM_SKIP_NO_NEW_MATERIAL: &str = "no_new_material";
pub const DREAM_SKIP_AWAITING_REVIEW: &str = "awaiting_review";

/// How dream edits land in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DreamApplyMode {
    /// Edits are applied immediately; the whole dream can be undone via its pre-dream snapshot.
    Auto,
    /// Edits are stored as proposals until the owner applies or discards them.
    Review,
}

impl DreamApplyMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "auto" => Some(Self::Auto),
            "review" => Some(Self::Review),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Review => "review",
        }
    }
}

/// One transcript line handed to the dream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DreamMessage {
    pub sequence: i64,
    pub sender: String,
    pub content: String,
    pub created_at: DateTime<Utc>,
}

/// Messages of one channel ("session") since the last dream, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DreamSession {
    pub channel_id: Uuid,
    pub kind: String,
    pub title: String,
    pub messages: Vec<DreamMessage>,
}

/// Transcript material gathered for one dream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DreamMaterial {
    pub sessions: Vec<DreamSession>,
    pub message_count: i64,
    /// Highest message sequence included; becomes the next dream cursor.
    pub max_sequence: i64,
}

/// A single memory edit made or proposed by a dream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DreamOperation {
    pub id: String,
    /// `add` or `retire`.
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_id: Option<String>,
    pub fact: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// `applied`, `proposed`, `discarded`, `skipped` or `refused`.
    pub status: String,
}

/// Dream journal entry persisted in `runs.result_summary.dream`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DreamRecord {
    /// `scheduled` or `manual`.
    pub trigger: String,
    pub apply_mode: DreamApplyMode,
    /// `pending`, `applied` or `discarded` for review-mode dreams with proposals.
    #[serde(default)]
    pub review: Option<String>,
    #[serde(default)]
    pub sessions_reviewed: i64,
    #[serde(default)]
    pub messages_reviewed: i64,
    #[serde(default)]
    pub message_cursor: i64,
    #[serde(default)]
    pub facts_before: i64,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub operations: Vec<DreamOperation>,
    #[serde(default)]
    pub partial: bool,
    #[serde(default)]
    pub reviewed_at: Option<DateTime<Utc>>,
}

impl DreamRecord {
    pub fn new(trigger: &str, apply_mode: DreamApplyMode, facts_before: i64) -> Self {
        Self {
            trigger: trigger.to_owned(),
            apply_mode,
            review: None,
            sessions_reviewed: 0,
            messages_reviewed: 0,
            message_cursor: 0,
            facts_before,
            summary: None,
            operations: Vec::new(),
            partial: false,
            reviewed_at: None,
        }
    }

    /// Read the dream record out of a `runs.result_summary` value.
    pub fn from_result_summary(summary: Option<&Value>) -> Option<Self> {
        summary
            .and_then(|s| s.get("dream"))
            .and_then(|d| serde_json::from_value(d.clone()).ok())
    }

    pub fn has_proposals(&self) -> bool {
        self.operations.iter().any(|op| op.status == "proposed")
    }
}

/// Truncate to at most `max` characters, appending an ellipsis when cut.
pub fn truncate_chars(raw: &str, max: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// System prompt describing the four dream phases (Orient, Gather signal, Consolidate, Prune).
pub fn build_dream_system_prompt(today: &str, write_budget: u32, retire_budget: u32) -> String {
    format!(
        "You are dreaming: a quiet, reflective pass over your long-term memory between conversations. \
Nobody is waiting for you and you must never message the user.\n\
Today is {today}.\n\n\
Work in four phases:\n\
1. Orient - read your current memory facts and notice what you already know.\n\
2. Gather signal - skim the recent conversation excerpts for durable knowledge: facts about your owner, \
their preferences and decisions, recurring mistakes, and workflows that worked. Ignore one-off chatter, \
greetings, secrets or credentials, and anything you would only be guessing.\n\
3. Consolidate - record each new durable fact with memory_write (one self-contained fact per call, \
written in the language your owner uses, with absolute dates instead of words like \"yesterday\"). \
Merge duplicates by writing one merged fact and retiring the originals. When a conversation contradicts \
a stored fact, write the corrected fact and retire the stale one.\n\
4. Prune - retire stale, duplicated or contradicted facts with memory_retire, always with a short reason. \
Never retire facts whose origin is \"owner\".\n\n\
Budget for this dream: at most {write_budget} memory_write calls and {retire_budget} memory_retire calls. \
If nothing deserves to change, make no tool calls.\n\
When you are done, reply with a short dream journal of one to three sentences, in your owner's language, \
describing what you noticed and what you changed."
    )
}

fn sender_line(msg: &DreamMessage) -> String {
    format!(
        "[{}] {}: {}",
        msg.created_at.format("%Y-%m-%d %H:%M"),
        msg.sender,
        msg.content
    )
}

/// User prompt carrying the current memory facts and grouped transcript excerpts.
pub fn build_dream_prompt(bot_name: &str, facts: &[Value], material: &DreamMaterial) -> String {
    let facts_json = serde_json::to_string(facts).unwrap_or_else(|_| "[]".to_owned());
    let mut out = format!(
        "Dream for '{bot_name}'.\n\n## Current memory ({} facts)\n{facts_json}\n\n",
        facts.len()
    );
    if material.sessions.is_empty() {
        out.push_str(
            "## Recent conversations\nNo new conversations since the last dream; focus on consolidating and pruning memory.\n",
        );
        return out;
    }
    out.push_str(&format!(
        "## Recent conversations ({} sessions, {} messages since the last dream)\n",
        material.sessions.len(),
        material.message_count
    ));
    for session in &material.sessions {
        out.push_str(&format!("\n### {} ({})\n", session.title, session.kind));
        for msg in &session.messages {
            out.push_str(&sender_line(msg));
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn apply_mode_round_trip_and_truncate() {
        assert_eq!(
            DreamApplyMode::parse("review"),
            Some(DreamApplyMode::Review)
        );
        assert_eq!(DreamApplyMode::parse("auto").unwrap().as_str(), "auto");
        assert_eq!(DreamApplyMode::parse("x"), None);
        assert_eq!(truncate_chars("  短句  ", 10), "短句");
        assert_eq!(truncate_chars("abcdef", 4), "abc…");
    }

    #[test]
    fn record_round_trips_through_result_summary() {
        let mut rec = DreamRecord::new("manual", DreamApplyMode::Review, 3);
        rec.operations.push(DreamOperation {
            id: "op-1".to_owned(),
            action: "add".to_owned(),
            logical_id: None,
            fact: "Owner prefers tea".to_owned(),
            tier: Some("note".to_owned()),
            reason: None,
            status: "proposed".to_owned(),
        });
        let summary = serde_json::json!({ "dream": rec });
        assert_eq!(summary["dream"]["applyMode"], "review");
        let back = DreamRecord::from_result_summary(Some(&summary)).unwrap();
        assert!(back.has_proposals());
        assert_eq!(back, rec);
    }

    #[test]
    fn prompt_groups_sessions_and_mentions_phases() {
        let material = DreamMaterial {
            sessions: vec![DreamSession {
                channel_id: Uuid::nil(),
                kind: "bot_dm".to_owned(),
                title: "Direct chat".to_owned(),
                messages: vec![DreamMessage {
                    sequence: 7,
                    sender: "Owner".to_owned(),
                    content: "I moved to Hangzhou".to_owned(),
                    created_at: Utc.with_ymd_and_hms(2026, 12, 23, 9, 30, 0).unwrap(),
                }],
            }],
            message_count: 1,
            max_sequence: 7,
        };
        let prompt = build_dream_prompt("Snow", &[], &material);
        assert!(prompt.contains("### Direct chat (bot_dm)"));
        assert!(prompt.contains("[2026-12-23 09:30] Owner: I moved to Hangzhou"));
        let sys = build_dream_system_prompt("2026-12-24", 10, 3);
        for phase in ["Orient", "Gather signal", "Consolidate", "Prune"] {
            assert!(sys.contains(phase));
        }
        assert!(
            build_dream_prompt("Snow", &[], &DreamMaterial::default())
                .contains("No new conversations")
        );
    }
}
