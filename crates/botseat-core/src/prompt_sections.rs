//! Zero-IO Epoch prefix freezing, bounded LCS `<instructions_update>` diffing,
//! `<automation_status>` delta & cleared-state rendering, Layer 3 `<timestamp>` formatting,
//! Epoch model replay log structures, and lenient JSON tool-argument repair (`Spec 004.2`).

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::tool_contracts::{FrozenToolPlan, sha256_short_hex};

/// Bounded dynamic-programming cell budget for LCS line diffs (`500 x 500`).
const MAX_LCS_CELLS: usize = 250_000;
/// Maximum retained replay turn entries in one Compaction Epoch before compaction/sliding window.
pub const MAX_REPLAY_TURNS_PER_EPOCH: usize = 40;
/// Maximum retained characters per individual tool result stored in `modelReplayLog`
/// (sized so full `FindTools` namespace responses replay byte-identically without prefix drift).
pub const MAX_REPLAY_TOOL_OUTPUT_CHARS: usize = 98_304;

/// Explicit cleared reminder emitted when the user/bot deletes the last active routine.
pub const AUTOMATION_STATUS_CLEARED: &str = "<system_reminder>\n<automation_status>\nYou currently have no configured routines.\n</automation_status>\n</system_reminder>";

/// Frozen Layer 1 snapshot pinned for the duration of one `compaction_epoch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrefixFreezeSnapshot {
    pub epoch: i32,
    pub bot_instructions: String,
    pub user_info: String,
    pub tool_plan: FrozenToolPlan,
    pub tools_sha: String,
    pub system_sha: String,
    pub prefix_sha: String,
    /// Per-section SHA-256 baseline captured when Layer 1 was frozen for this Epoch.
    /// Used as the ONLY Layer 1 baseline for visibility checks (`Spec 004.2` §6.3).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub frozen_section_shas: BTreeMap<String, String>,
}

/// Receipt tracking the last delivered render of a dynamic prompt section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionReceipt {
    pub compaction_epoch: i32,
    pub render: String,
    pub sha: String,
}

/// Persisted tool call summary inside a replayable Epoch turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayToolCall {
    pub call_id: String,
    pub tool_name: String,
    pub arguments: String,
}

/// Persisted message inside `modelReplayLog` for deterministic cross-turn prefix replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ReplayToolCall>,
}

/// One completed foreground turn persisted inside `context_sessions.prompt_snapshot.modelReplayLog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayTurnEntry {
    pub epoch: i32,
    pub user_content: String,
    pub messages: Vec<ReplayMessage>,
    /// Map of `namespace -> catalog_sha` whose full `FindTools` schemas were delivered in this turn.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub find_tools_delivered: BTreeMap<String, String>,
    /// Map of `section_name -> sha` whose delta/status block was embedded in this turn's user message.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sections_delivered: BTreeMap<String, String>,
    /// Highest `channel_messages.sequence` already covered by this turn so subsequent turns can
    /// inject newly arrived group peer messages, routine pushes, or multi-user messages into Layer 3
    /// without mutating the frozen replay prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through_channel_seq: Option<i64>,
    /// Optional run ID that produced this replayed turn so Layer 3 `<recent_channel_updates>`
    /// never duplicates assistant replies already present in `modelReplayLog`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
}

/// Strongly-typed view of the Spec 004.2 fields stored inside `context_sessions.prompt_snapshot`
/// while preserving all pre-existing keys (`compactionSummary`, `archiveId`, `throughSequence`, etc.).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptSnapshotState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix_freeze: Option<PrefixFreezeSnapshot>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub section_receipts: BTreeMap<String, SectionReceipt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_replay_log: Vec<ReplayTurnEntry>,
}

impl PromptSnapshotState {
    pub fn from_snapshot_value(raw: &Value) -> Self {
        let Some(obj) = raw.as_object() else {
            return Self::default();
        };
        let prefix_freeze = obj
            .get("prefixFreeze")
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        let section_receipts = obj
            .get("sectionReceipts")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let model_replay_log = obj
            .get("modelReplayLog")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        Self {
            prefix_freeze,
            section_receipts,
            model_replay_log,
        }
    }

    /// Merge this state back into an existing `prompt_snapshot` JSONB object without touching
    /// legacy keys (`compactionSummary`, `archiveId`, `throughSequence`, etc.).
    pub fn merge_into_snapshot_value(&self, existing: &Value) -> Value {
        let mut map = existing.as_object().cloned().unwrap_or_else(Map::new);
        match &self.prefix_freeze {
            Some(pf) => {
                map.insert(
                    "prefixFreeze".to_owned(),
                    serde_json::to_value(pf).unwrap_or(Value::Null),
                );
            }
            None => {
                map.remove("prefixFreeze");
            }
        }
        map.insert(
            "sectionReceipts".to_owned(),
            serde_json::to_value(&self.section_receipts).unwrap_or_else(|_| json!({})),
        );
        map.insert(
            "modelReplayLog".to_owned(),
            serde_json::to_value(&self.model_replay_log).unwrap_or_else(|_| json!([])),
        );
        Value::Object(map)
    }

    /// Keep only replay entries belonging to `epoch` and bounded to `MAX_REPLAY_TURNS_PER_EPOCH`.
    pub fn prune_replay_for_epoch(&mut self, epoch: i32) {
        self.model_replay_log.retain(|entry| entry.epoch == epoch);
        if self.model_replay_log.len() > MAX_REPLAY_TURNS_PER_EPOCH {
            let drop_count = self.model_replay_log.len() - MAX_REPLAY_TURNS_PER_EPOCH;
            self.model_replay_log.drain(0..drop_count);
        }
    }

    /// Return the latest `sha` for `section` still visibly present inside the current Epoch's
    /// outbound `model_replay_log` (if any).
    pub fn latest_section_sha_in_replay(&self, epoch: i32, section: &str) -> Option<&str> {
        self.model_replay_log
            .iter()
            .rev()
            .filter(|t| t.epoch == epoch)
            .find_map(|t| t.sections_delivered.get(section).map(String::as_str))
    }

    /// Return the highest `through_channel_seq` recorded in the current Epoch's replay log.
    pub fn latest_replay_channel_seq(&self, epoch: i32) -> Option<i64> {
        self.model_replay_log
            .iter()
            .filter(|t| t.epoch == epoch)
            .filter_map(|t| t.through_channel_seq)
            .max()
    }

    /// Check whether a given `(section, sha)` is still visibly present in the current Epoch's
    /// outbound `model_replay_log` (or frozen Layer 1 when `frozen_baseline_sha == sha`).
    pub fn is_section_visible_in_context(
        &self,
        epoch: i32,
        section: &str,
        live_sha: &str,
        frozen_baseline_sha: Option<&str>,
    ) -> bool {
        if let Some(last_in_replay) = self.latest_section_sha_in_replay(epoch, section) {
            return last_in_replay == live_sha;
        }
        if let Some(base) = frozen_baseline_sha {
            return base == live_sha;
        }
        false
    }

    /// Collect the latest `namespace -> sha` map of `FindTools` full schemas still visibly present
    /// inside the current Epoch's outbound `model_replay_log`.
    pub fn visible_find_tools_in_context(&self, epoch: i32) -> BTreeMap<String, String> {
        let mut visible = BTreeMap::new();
        for entry in self.model_replay_log.iter().filter(|t| t.epoch == epoch) {
            for (ns, sha) in &entry.find_tools_delivered {
                visible.insert(ns.clone(), sha.clone());
            }
        }
        visible
    }
}

/// Summary of one routine rendered into `<automation_status>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineStatusItem {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub schedule_summary: String,
    pub enabled: bool,
    pub next_run_at: Option<String>,
}

/// Render `<automation_status>` reminder from the bot's active routines.
/// Returns `None` when the bot has zero routines.
pub fn render_automation_status_block(routines: &[RoutineStatusItem]) -> Option<String> {
    if routines.is_empty() {
        return None;
    }
    let mut sorted = routines.to_vec();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let mut lines = vec![
        "<system_reminder>".to_owned(),
        "<automation_status>".to_owned(),
        "Current routines (id | slug | name | schedule | state | nextRunAt; prompts omitted — call UpdateRoutine(action=\"get\", id=...) before editing):".to_owned(),
    ];
    for r in &sorted {
        let state = if r.enabled { "enabled" } else { "paused" };
        let next = r.next_run_at.as_deref().unwrap_or("n/a");
        lines.push(format!(
            "- {} | {} | {} | {} | {} | next={}",
            r.id, r.slug, r.name, r.schedule_summary, state, next
        ));
    }
    lines.push("</automation_status>".to_owned());
    lines.push("</system_reminder>".to_owned());
    Some(lines.join("\n"))
}

/// Decide whether `<automation_status>` (or `AUTOMATION_STATUS_CLEARED`) must be emitted in Layer 3.
/// Enforces the context-visibility invariant: if the prior reminder is no longer in the current
/// outbound Epoch replay history, it is re-emitted rather than blindly omitted.
pub fn decide_automation_status_delta(
    state: &PromptSnapshotState,
    epoch: i32,
    routines: &[RoutineStatusItem],
) -> Option<(String, String)> {
    let live_opt = render_automation_status_block(routines);
    let prev_receipt = state.section_receipts.get("automations");

    match live_opt {
        Some(live) => {
            let live_sha = sha256_short_hex(&live);
            let still_visible =
                state.is_section_visible_in_context(epoch, "automations", &live_sha, None);
            if still_visible
                && prev_receipt.is_some_and(|r| r.compaction_epoch == epoch && r.sha == live_sha)
            {
                return None;
            }
            Some((live, live_sha))
        }
        None => {
            let cleared_sha = sha256_short_hex(AUTOMATION_STATUS_CLEARED);
            let had_prior = prev_receipt.is_some();
            if !had_prior {
                return None;
            }
            let cleared_already_visible =
                state.is_section_visible_in_context(epoch, "automations", &cleared_sha, None);
            if cleared_already_visible
                && prev_receipt.is_some_and(|r| r.compaction_epoch == epoch && r.sha == cleared_sha)
            {
                return None;
            }
            Some((AUTOMATION_STATUS_CLEARED.to_owned(), cleared_sha))
        }
    }
}

/// Label table for `<instructions_update>` sections.
pub fn section_label(section_key: &str) -> &'static str {
    match section_key {
        "active_bots" => "Teammates and active bots",
        "user_profile" => "User profile",
        "bot_instructions" => "Identity",
        "memory_private" => "Memory",
        "memory_shared" => "Shared user memory",
        "group_board" => "Group task board",
        "group_goal" => "Group goal",
        "dynamic_catalog" => "Dynamic tool catalog",
        "task_profiles" => "Subagent executor profiles",
        _ => "Context update",
    }
}

/// Compute a bounded LCS line diff (deletion-first ties) between `previous` and `next`.
/// Falls back to full replacement when the edit is not shorter than replacing or exceeds cell cap.
pub fn render_section_diff(section_key: &str, previous: &str, next: &str) -> String {
    let heading = format!("## {}", section_label(section_key));
    if next.trim().is_empty() {
        return format!("{heading}\n(This section is now empty.)");
    }
    let replacement = format!("{heading}\n{next}");
    if previous.trim().is_empty() {
        return replacement;
    }
    let before: Vec<&str> = previous.lines().collect();
    let after: Vec<&str> = next.lines().collect();
    if before.len().saturating_mul(after.len()) > MAX_LCS_CELLS {
        return replacement;
    }
    let rows = before.len() + 1;
    let cols = after.len() + 1;
    let mut lcs = vec![0u32; rows * cols];
    for i in (0..before.len()).rev() {
        for j in (0..after.len()).rev() {
            lcs[i * cols + j] = if before[i] == after[j] {
                lcs[(i + 1) * cols + (j + 1)] + 1
            } else {
                lcs[(i + 1) * cols + j].max(lcs[i * cols + (j + 1)])
            };
        }
    }
    let mut edits = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < before.len() && j < after.len() {
        if before[i] == after[j] {
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * cols + j] >= lcs[i * cols + (j + 1)] {
            edits.push(format!("- {}", before[i]));
            i += 1;
        } else {
            edits.push(format!("+ {}", after[j]));
            j += 1;
        }
    }
    while i < before.len() {
        edits.push(format!("- {}", before[i]));
        i += 1;
    }
    while j < after.len() {
        edits.push(format!("+ {}", after[j]));
        j += 1;
    }
    if edits.len() >= after.len() {
        replacement
    } else {
        let mut out = vec![format!("{heading} (changed lines only)")];
        out.extend(edits);
        out.join("\n")
    }
}

/// Build an `<instructions_update>` tail block for all sections whose live render differs from
/// the last render visible in this Epoch.
pub fn render_instructions_update_block(diffs: &[String]) -> Option<String> {
    if diffs.is_empty() {
        return None;
    }
    Some(format!(
        "<system_reminder>\n<instructions_update>\nThese context sections changed since your frozen session prefix was rendered. Sections marked \"(changed lines only)\" list added (+) and removed (-) lines relative to the previous version; other sections replace it in full:\n\n{}\n</instructions_update>\n</system_reminder>",
        diffs.join("\n\n")
    ))
}

/// Format Layer 3 `<timestamp>` anchor appended ONLY to the latest user message (never system prompt).
/// Includes UTC instant, optional local wall-clock string + IANA timezone, and gap notice when >= 1 hour.
pub fn format_timestamp_reminder(
    now_utc: DateTime<Utc>,
    local_wall_clock: Option<&str>,
    time_zone: Option<&str>,
    previous_message_at: Option<DateTime<Utc>>,
) -> String {
    let iso = now_utc.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut lines = vec!["<timestamp>".to_owned()];
    match (local_wall_clock, time_zone) {
        (Some(local), Some(tz)) if !local.trim().is_empty() && !tz.trim().is_empty() => {
            lines.push(format!(
                "Current date and time for the user: {local} ({tz}). UTC: {iso}."
            ));
            lines.push(
                "Use the user's local timezone for times you mention or schedule unless they specify another timezone."
                    .to_owned(),
            );
        }
        _ => {
            lines.push(format!("Current UTC date and time: {iso}."));
        }
    }
    if let Some(prev) = previous_message_at {
        let gap = now_utc.signed_duration_since(prev);
        if gap >= Duration::hours(1) {
            let hours = gap.num_hours();
            let desc = if hours < 48 {
                format!("{hours} hour{}", if hours == 1 { "" } else { "s" })
            } else {
                format!("{} days", (hours + 12) / 24)
            };
            lines.push(format!(
                "The previous message in this chat was sent {desc} earlier. Time passing is not an error in what you said earlier."
            ));
        }
    }
    lines.push("</timestamp>".to_owned());
    lines.join("\n")
}

/// Leniently repair tool arguments when a model serializes `arguments` as a JSON string
/// (or wraps it in markdown code fences) instead of passing a JSON object directly.
pub fn repair_lenient_tool_arguments(raw: Option<&Value>) -> Result<Value, String> {
    let Some(val) = raw else {
        return Ok(json!({}));
    };
    match val {
        Value::Null => Ok(json!({})),
        Value::Object(_) => Ok(val.clone()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(json!({}));
            }
            let unfenced = strip_json_fence(trimmed);
            if let Ok(parsed) = serde_json::from_str::<Value>(unfenced) {
                if parsed.is_object() {
                    return Ok(parsed);
                }
                // Handle double-encoded JSON strings `"{\"a\":1}"`
                if let Some(inner) = parsed.as_str()
                    && let Ok(inner_val) = serde_json::from_str::<Value>(inner.trim())
                    && inner_val.is_object()
                {
                    return Ok(inner_val);
                }
            }
            // Repair common trailing comma before `}` or `]`
            let no_trailing = unfenced
                .replace(",}", "}")
                .replace(", }", "}")
                .replace(",]", "]")
                .replace(", ]", "]");
            if let Ok(parsed) = serde_json::from_str::<Value>(&no_trailing)
                && parsed.is_object()
            {
                return Ok(parsed);
            }
            Err("Failed to parse `arguments` string as a JSON object. Pass `arguments` as a JSON object literal.".to_owned())
        }
        _ => Err("Tool `arguments` must be a JSON object.".to_owned()),
    }
}

fn strip_json_fence(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let after_lang = rest.find('\n').map(|i| &rest[i + 1..]).unwrap_or(rest);
        after_lang.strip_suffix("```").unwrap_or(after_lang).trim()
    } else {
        trimmed
    }
}

/// Deterministically bound a tool output string to strictly `<= max_chars` Unicode scalar values
/// (preserving both head and tail context around an explicit truncation marker).
///
/// Strictly idempotent: calling `bound_tool_output_chars(&bound_tool_output_chars(s, n), n)`
/// always returns the exact same bytes, guaranteeing zero prefix drift between in-loop messages
/// and persisted `modelReplayLog` entries.
pub fn bound_tool_output_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let marker = format!("\n[...truncated {count} chars...]\n");
    let marker_len = marker.chars().count();
    if max_chars <= marker_len {
        return text.chars().take(max_chars).collect();
    }
    let content_budget = max_chars - marker_len;
    let head_len = (content_budget * 2) / 3;
    let tail_len = content_budget.saturating_sub(head_len);
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text
        .chars()
        .rev()
        .take(tail_len)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{head}{marker}{tail}")
}

/// Truncate long tool output deterministically when storing in `modelReplayLog`.
pub fn bound_replay_tool_output(text: &str) -> String {
    bound_tool_output_chars(text, MAX_REPLAY_TOOL_OUTPUT_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcs_diff_emits_compact_changed_lines_and_falls_back_to_replacement_when_smaller() {
        let prev = "line1\nline2\nline3\nline4\nline5";
        let next = "line1\nline2\nline3-edited\nline4\nline5";
        let diff = render_section_diff("memory_private", prev, next);
        assert!(diff.contains("(changed lines only)"));
        assert!(diff.contains("- line3"));
        assert!(diff.contains("+ line3-edited"));

        let small_replace = render_section_diff("memory_private", "a\nb\nc", "x");
        assert!(!small_replace.contains("(changed lines only)"));
        assert!(small_replace.ends_with("\nx"));
    }

    #[test]
    fn automation_status_emits_cleared_when_last_routine_deleted_and_respects_visibility() {
        let mut state = PromptSnapshotState::default();
        // Brand new session with 0 routines emits nothing
        assert!(decide_automation_status_delta(&state, 1, &[]).is_none());

        let item = RoutineStatusItem {
            id: "r1".to_owned(),
            slug: "daily-news".to_owned(),
            name: "每日新闻".to_owned(),
            schedule_summary: "0 8 * * *".to_owned(),
            enabled: true,
            next_run_at: Some("2026-12-25T00:00:00Z".to_owned()),
        };
        let (rendered, sha) =
            decide_automation_status_delta(&state, 1, std::slice::from_ref(&item))
                .expect("must emit initial status");
        assert!(rendered.contains("每日新闻"));

        // Save receipt WITHOUT replay visibility -> must still re-emit (visibility invariant!)
        state.section_receipts.insert(
            "automations".to_owned(),
            SectionReceipt {
                compaction_epoch: 1,
                render: rendered.clone(),
                sha: sha.clone(),
            },
        );
        assert!(decide_automation_status_delta(&state, 1, std::slice::from_ref(&item)).is_some());

        // Once visibly recorded in current Epoch replay log -> omitted (0 bytes!)
        let mut delivered = BTreeMap::new();
        delivered.insert("automations".to_owned(), sha);
        state.model_replay_log.push(ReplayTurnEntry {
            epoch: 1,
            user_content: "hi".to_owned(),
            messages: Vec::new(),
            find_tools_delivered: BTreeMap::new(),
            sections_delivered: delivered,
            through_channel_seq: Some(1),
            run_id: None,
        });
        assert!(decide_automation_status_delta(&state, 1, std::slice::from_ref(&item)).is_none());

        // Delete last routine -> emits explicit cleared reminder!
        let (cleared, _) =
            decide_automation_status_delta(&state, 1, &[]).expect("must emit cleared reminder");
        assert_eq!(cleared, AUTOMATION_STATUS_CLEARED);

        // Sliding window eviction test (`Spec 004.2` §6.3):
        // Once the turn carrying a section delta slides out of `model_replay_log`,
        // `is_section_visible_in_context` against the frozen Layer 1 baseline MUST return false
        // so the caller re-emits the full live section instead of omitting it.
        let mut slide_state = PromptSnapshotState::default();
        let frozen_sha = sha256_short_hex("v1-baseline");
        let v2_sha = sha256_short_hex("v2-updated");
        let mut turn1_sec = BTreeMap::new();
        turn1_sec.insert("memory_private".to_owned(), v2_sha.clone());
        slide_state.model_replay_log.push(ReplayTurnEntry {
            epoch: 1,
            user_content: "turn 1".to_owned(),
            messages: Vec::new(),
            find_tools_delivered: BTreeMap::new(),
            sections_delivered: turn1_sec,
            through_channel_seq: Some(1),
            run_id: None,
        });
        assert!(slide_state.is_section_visible_in_context(
            1,
            "memory_private",
            &v2_sha,
            Some(&frozen_sha),
        ));
        for i in 0..MAX_REPLAY_TURNS_PER_EPOCH {
            slide_state.model_replay_log.push(ReplayTurnEntry {
                epoch: 1,
                user_content: format!("turn {}", i + 2),
                messages: Vec::new(),
                find_tools_delivered: BTreeMap::new(),
                sections_delivered: BTreeMap::new(),
                through_channel_seq: Some((i + 2) as i64),
                run_id: None,
            });
        }
        slide_state.prune_replay_for_epoch(1);
        assert!(
            !slide_state.is_section_visible_in_context(
                1,
                "memory_private",
                &v2_sha,
                Some(&frozen_sha),
            ),
            "evicted delta must not be treated as visible against stale Layer 1 baseline"
        );
        assert!(
            slide_state
                .latest_section_sha_in_replay(1, "memory_private")
                .is_none()
        );
    }

    #[test]
    fn lenient_tool_argument_repair_handles_stringified_and_fenced_json() {
        assert_eq!(
            repair_lenient_tool_arguments(Some(&json!("{\"url\":\"https://example.com\"}")))
                .unwrap(),
            json!({"url": "https://example.com"})
        );
        assert_eq!(
            repair_lenient_tool_arguments(Some(&json!("```json\n{\"a\": 1,}\n```"))).unwrap(),
            json!({"a": 1})
        );
        assert!(repair_lenient_tool_arguments(Some(&json!("not json"))).is_err());
    }

    #[test]
    fn prompt_snapshot_merge_preserves_legacy_compaction_keys() {
        let legacy = json!({
            "compactionSummary": "Old summary",
            "archiveId": "arch-1",
            "throughSequence": 42
        });
        let mut state = PromptSnapshotState::from_snapshot_value(&legacy);
        state.section_receipts.insert(
            "automations".to_owned(),
            SectionReceipt {
                compaction_epoch: 2,
                render: "x".to_owned(),
                sha: "abc".to_owned(),
            },
        );
        let merged = state.merge_into_snapshot_value(&legacy);
        assert_eq!(merged["compactionSummary"], "Old summary");
        assert_eq!(merged["archiveId"], "arch-1");
        assert_eq!(merged["throughSequence"], 42);
        assert!(merged["sectionReceipts"]["automations"].is_object());
    }

    #[test]
    fn bound_replay_tool_output_is_strictly_bounded_and_idempotent() {
        let huge = format!("HEAD-{}TAIL", "中文字符abc123".repeat(25_000));
        assert!(huge.chars().count() > MAX_REPLAY_TOOL_OUTPUT_CHARS);

        let once = bound_replay_tool_output(&huge);
        assert!(
            once.chars().count() <= MAX_REPLAY_TOOL_OUTPUT_CHARS,
            "bounded output exceeded cap: {}",
            once.chars().count()
        );
        assert!(once.starts_with("HEAD-"));
        assert!(once.ends_with("TAIL"));
        assert!(once.contains("[...truncated "));

        // Calling a second time on persistence MUST be a 0-byte no-op
        let twice = bound_replay_tool_output(&once);
        assert_eq!(once, twice);
    }
}
