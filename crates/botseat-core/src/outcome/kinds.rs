//! Unified Outcome kinds (`FP-038`), field validations, conversions, actions, and note memory summary.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enums::OutcomeKind;
use crate::error::CoreError;
use crate::outcome::errors::OutcomeErrors;

/// Maximum length (in Unicode scalar values) of a note summary synced to `memory_facts`.
pub const MAX_NOTE_MEMORY_SUMMARY_CHARS: usize = 500;

/// Valid statuses per `OutcomeKind` aligned with Spec 006 §4.2.1 & §4.2.2.
pub fn valid_statuses_for_kind(kind: OutcomeKind) -> &'static [&'static str] {
    match kind {
        OutcomeKind::Standard => &[
            "draft",
            "planning",
            "pending_approval",
            "approved",
            "running",
            "decision_pending",
            "human_action_pending",
            "review_pending",
            "paused",
            "failed",
            "accepted",
            "cancelled",
        ],
        OutcomeKind::Tracked => &["running", "decision_pending", "accepted", "cancelled"],
        OutcomeKind::ScheduledOnce => &[
            "scheduled",
            "preparing",
            "running",
            "paused",
            "failed",
            "accepted",
            "cancelled",
        ],
        OutcomeKind::Todo => &["suggested", "open", "waiting", "accepted", "cancelled"],
        OutcomeKind::ExploreIdea => &["draft", "exploring", "cancelled"],
        OutcomeKind::Note => &["active", "archived", "cancelled"],
    }
}

/// Default initial status when creating an Outcome of `kind`.
pub fn initial_status_for_kind(kind: OutcomeKind, suggested: bool) -> &'static str {
    match kind {
        OutcomeKind::Standard => "draft",
        OutcomeKind::Tracked => "running",
        OutcomeKind::ScheduledOnce => "scheduled",
        OutcomeKind::Todo => {
            if suggested {
                "suggested"
            } else {
                "open"
            }
        }
        OutcomeKind::ExploreIdea => "draft",
        OutcomeKind::Note => "active",
    }
}

/// Whether a status is terminal for the given kind.
pub fn is_terminal_status(kind: OutcomeKind, status: &str) -> bool {
    match kind {
        OutcomeKind::Note => false, // Archived/cancelled notes can be unarchived back to active.
        _ => matches!(status, "accepted" | "cancelled"),
    }
}

/// Input validation parameters for creating a unified Outcome (`POST /api/v0/outcomes`).
#[derive(Debug, Clone)]
pub struct CreateOutcomeValidation<'a> {
    pub kind: OutcomeKind,
    pub title: &'a str,
    pub description: Option<&'a str>,
    pub bot_id: Option<Uuid>,
    pub due_at: Option<DateTime<Utc>>,
    pub scheduled_at: Option<DateTime<Utc>>,
    pub prepare_at: Option<DateTime<Utc>>,
    pub sync_to_memory: Option<bool>,
    pub budget: Option<&'a Value>,
    pub urgency: Option<&'a str>,
}

/// Validate all kind-specific invariants on Outcome creation (`FP-038` Req 1.1).
pub fn validate_create_outcome(input: &CreateOutcomeValidation<'_>) -> Result<(), CoreError> {
    if input.title.trim().is_empty() {
        return Err(OutcomeErrors::invalid_request(
            "Outcome title must not be empty",
        ));
    }
    if input.title.chars().count() > 500 {
        return Err(OutcomeErrors::invalid_request(
            "Outcome title exceeds 500 characters",
        ));
    }

    if let Some(urg) = input.urgency
        && !matches!(urg, "low" | "normal" | "high")
    {
        return Err(OutcomeErrors::invalid_request(
            "urgency must be one of 'low', 'normal', or 'high'",
        ));
    }

    match input.kind {
        OutcomeKind::Standard | OutcomeKind::Tracked => {
            if input.bot_id.is_none() {
                return Err(OutcomeErrors::outcome_bot_required(format!(
                    "Outcome kind '{}' requires botId",
                    input.kind.as_str()
                )));
            }
        }
        OutcomeKind::ScheduledOnce => {
            if input.bot_id.is_none() {
                return Err(OutcomeErrors::outcome_bot_required(
                    "Outcome kind 'scheduled_once' requires botId",
                ));
            }
            if input.scheduled_at.is_none() {
                return Err(OutcomeErrors::invalid_schedule(
                    "Outcome kind 'scheduled_once' requires scheduledAt",
                ));
            }
            let has_desc = input
                .description
                .map(str::trim)
                .is_some_and(|s| !s.is_empty());
            if !has_desc {
                return Err(OutcomeErrors::invalid_request(
                    "Outcome kind 'scheduled_once' requires non-empty description",
                ));
            }
        }
        OutcomeKind::Todo | OutcomeKind::ExploreIdea | OutcomeKind::Note => {}
    }

    if let Some(prepare_at) = input.prepare_at {
        if let Some(scheduled_at) = input.scheduled_at
            && prepare_at >= scheduled_at
        {
            return Err(OutcomeErrors::invalid_schedule(
                "prepareAt must be strictly earlier than scheduledAt",
            ));
        }
        if let Some(due_at) = input.due_at
            && prepare_at >= due_at
        {
            return Err(OutcomeErrors::invalid_schedule(
                "prepareAt must be strictly earlier than dueAt",
            ));
        }
    }

    if input.sync_to_memory.is_some() && input.kind != OutcomeKind::Note {
        return Err(OutcomeErrors::invalid_outcome_kind(
            "syncToMemory is only permitted for kind 'note'",
        ));
    }

    if input.budget.is_some() && input.kind != OutcomeKind::ExploreIdea {
        return Err(OutcomeErrors::invalid_outcome_kind(
            "budget on creation is only permitted for kind 'explore_idea'",
        ));
    }

    Ok(())
}

/// Validate in-place kind conversion (`POST /api/v0/outcomes/:id/convert`).
pub fn validate_convert_outcome(
    current_kind: OutcomeKind,
    current_status: &str,
    target_kind: OutcomeKind,
    bot_id: Option<Uuid>,
    scheduled_at: Option<DateTime<Utc>>,
    description: Option<&str>,
) -> Result<&'static str, CoreError> {
    if current_kind == target_kind {
        return Err(OutcomeErrors::outcome_conversion_invalid(
            "Outcome is already of the requested targetKind",
        ));
    }
    if is_terminal_status(current_kind, current_status) {
        return Err(OutcomeErrors::outcome_terminal(
            "Cannot convert an Outcome in a terminal status",
        ));
    }
    // Standard outcomes with approved/running work cannot be downgraded arbitrarily.
    if current_kind == OutcomeKind::Standard
        && !matches!(current_status, "draft" | "planning" | "pending_approval")
    {
        return Err(OutcomeErrors::outcome_conversion_invalid(format!(
            "Cannot convert standard Outcome from status '{current_status}'"
        )));
    }
    match target_kind {
        OutcomeKind::Standard | OutcomeKind::Tracked => {
            if bot_id.is_none() {
                return Err(OutcomeErrors::outcome_bot_required(format!(
                    "Converting to '{}' requires botId",
                    target_kind.as_str()
                )));
            }
        }
        OutcomeKind::ScheduledOnce => {
            if bot_id.is_none() {
                return Err(OutcomeErrors::outcome_bot_required(
                    "Converting to 'scheduled_once' requires botId",
                ));
            }
            if scheduled_at.is_none() {
                return Err(OutcomeErrors::invalid_schedule(
                    "Converting to 'scheduled_once' requires scheduledAt",
                ));
            }
            if description.map(str::trim).is_none_or(str::is_empty) {
                return Err(OutcomeErrors::invalid_request(
                    "Converting to 'scheduled_once' requires description",
                ));
            }
        }
        OutcomeKind::Todo | OutcomeKind::ExploreIdea | OutcomeKind::Note => {}
    }

    Ok(initial_status_for_kind(target_kind, false))
}

/// Unified lifecycle actions accepted by `POST /api/v0/outcomes/:id/actions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeAction {
    AcceptTodo,
    Restore,
    Pause,
    Resume,
    Archive,
    Unarchive,
    Cancel,
    Snooze,
    Complete,
    Dismiss,
    HandoffToBot,
    CloseTracked,
}

/// Computed result of applying an `OutcomeAction`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeActionTransition {
    pub next_status: String,
    pub next_kind: OutcomeKind,
    pub set_archived: Option<bool>,
    pub set_accepted: bool,
    pub set_cancelled: bool,
    pub clear_snooze: bool,
}

/// Validate and compute the next status/kind for a lifecycle action (`FP-038` Req 1.3 & 1.4).
pub fn evaluate_outcome_action(
    kind: OutcomeKind,
    current_status: &str,
    resume_status: Option<&str>,
    action: OutcomeAction,
    has_bot_id: bool,
    snooze_until: Option<DateTime<Utc>>,
) -> Result<OutcomeActionTransition, CoreError> {
    let mut transition = OutcomeActionTransition {
        next_status: current_status.to_owned(),
        next_kind: kind,
        set_archived: None,
        set_accepted: false,
        set_cancelled: false,
        clear_snooze: false,
    };

    match action {
        OutcomeAction::AcceptTodo => {
            if kind != OutcomeKind::Todo || current_status != "suggested" {
                return Err(OutcomeErrors::invalid_outcome_transition(
                    "accept_todo requires kind 'todo' in status 'suggested'",
                ));
            }
            transition.next_status = "open".to_owned();
        }
        OutcomeAction::Restore => {
            if kind == OutcomeKind::Note {
                if !matches!(current_status, "archived" | "cancelled") {
                    return Err(OutcomeErrors::invalid_outcome_transition(
                        "restore on note requires status 'archived' or 'cancelled'",
                    ));
                }
                transition.next_status = "active".to_owned();
                transition.set_archived = Some(false);
            } else if kind == OutcomeKind::Todo {
                if !matches!(current_status, "accepted" | "cancelled" | "waiting") {
                    return Err(OutcomeErrors::invalid_outcome_transition(
                        "restore on todo requires status 'accepted', 'cancelled', or 'waiting'",
                    ));
                }
                transition.next_status = "open".to_owned();
                transition.set_archived = Some(false);
                transition.clear_snooze = true;
            } else {
                return Err(OutcomeErrors::invalid_outcome_transition(format!(
                    "restore is not supported for kind '{}'",
                    kind.as_str()
                )));
            }
        }
        OutcomeAction::Pause => {
            if !matches!(kind, OutcomeKind::Standard | OutcomeKind::ScheduledOnce) {
                return Err(OutcomeErrors::invalid_outcome_transition(
                    "pause is only supported for 'standard' and 'scheduled_once' outcomes",
                ));
            }
            if matches!(current_status, "paused" | "accepted" | "cancelled") {
                return Err(OutcomeErrors::invalid_outcome_transition(format!(
                    "Cannot pause Outcome in status '{current_status}'"
                )));
            }
            transition.next_status = "paused".to_owned();
        }
        OutcomeAction::Resume => {
            if current_status != "paused" {
                return Err(OutcomeErrors::invalid_outcome_transition(
                    "resume requires status 'paused'",
                ));
            }
            let target = resume_status
                .filter(|s| valid_statuses_for_kind(kind).contains(s) && *s != "paused")
                .unwrap_or(match kind {
                    OutcomeKind::ScheduledOnce => "scheduled",
                    _ => "running",
                });
            transition.next_status = target.to_owned();
        }
        OutcomeAction::Archive => {
            if kind == OutcomeKind::Note {
                if current_status == "archived" {
                    return Err(OutcomeErrors::invalid_outcome_transition(
                        "Note is already archived",
                    ));
                }
                transition.next_status = "archived".to_owned();
            }
            transition.set_archived = Some(true);
        }
        OutcomeAction::Unarchive => {
            if kind == OutcomeKind::Note {
                // Req 1.4 & 8.5: unarchive restores BOTH archived AND cancelled notes to active.
                if !matches!(current_status, "archived" | "cancelled") {
                    return Err(OutcomeErrors::invalid_outcome_transition(
                        "unarchive on note requires status 'archived' or 'cancelled'",
                    ));
                }
                transition.next_status = "active".to_owned();
                transition.set_archived = Some(false);
            } else {
                transition.set_archived = Some(false);
            }
        }
        OutcomeAction::Cancel => {
            if current_status == "cancelled" {
                return Err(OutcomeErrors::invalid_outcome_transition(
                    "Outcome is already cancelled",
                ));
            }
            if current_status == "accepted" && kind != OutcomeKind::Note {
                return Err(OutcomeErrors::outcome_terminal(
                    "Accepted outcome cannot be cancelled",
                ));
            }
            transition.next_status = "cancelled".to_owned();
            transition.set_cancelled = true;
        }
        OutcomeAction::Snooze => {
            if kind != OutcomeKind::Todo {
                return Err(OutcomeErrors::invalid_outcome_transition(
                    "snooze is only supported for 'todo' outcomes",
                ));
            }
            if snooze_until.is_none() {
                return Err(OutcomeErrors::invalid_schedule(
                    "snooze requires snoozeUntil timestamp",
                ));
            }
            if !matches!(current_status, "open" | "waiting" | "suggested") {
                return Err(OutcomeErrors::invalid_outcome_transition(format!(
                    "Cannot snooze todo in status '{current_status}'"
                )));
            }
            transition.next_status = "waiting".to_owned();
        }
        OutcomeAction::Complete => {
            if !matches!(kind, OutcomeKind::Todo | OutcomeKind::ScheduledOnce) {
                return Err(OutcomeErrors::invalid_outcome_transition(
                    "complete action is only supported for 'todo' and 'scheduled_once'",
                ));
            }
            if is_terminal_status(kind, current_status) {
                return Err(OutcomeErrors::outcome_terminal(
                    "Outcome is already in a terminal status",
                ));
            }
            transition.next_status = "accepted".to_owned();
            transition.set_accepted = true;
            transition.clear_snooze = true;
        }
        OutcomeAction::Dismiss => {
            if kind != OutcomeKind::Todo || current_status != "suggested" {
                return Err(OutcomeErrors::invalid_outcome_transition(
                    "dismiss requires kind 'todo' in status 'suggested'",
                ));
            }
            transition.next_status = "cancelled".to_owned();
            transition.set_cancelled = true;
        }
        OutcomeAction::HandoffToBot => {
            if !matches!(
                kind,
                OutcomeKind::Todo | OutcomeKind::ExploreIdea | OutcomeKind::Note
            ) {
                return Err(OutcomeErrors::invalid_outcome_transition(
                    "handoff_to_bot requires kind 'todo', 'explore_idea', or 'note'",
                ));
            }
            if !has_bot_id {
                return Err(OutcomeErrors::outcome_bot_required(
                    "handoff_to_bot requires botId",
                ));
            }
            transition.next_kind = OutcomeKind::Standard;
            transition.next_status = "draft".to_owned();
        }
        OutcomeAction::CloseTracked => {
            if kind != OutcomeKind::Tracked {
                return Err(OutcomeErrors::invalid_outcome_transition(
                    "close_tracked requires kind 'tracked'",
                ));
            }
            if is_terminal_status(kind, current_status) {
                return Err(OutcomeErrors::outcome_terminal(
                    "Tracked outcome is already closed",
                ));
            }
            transition.next_status = "accepted".to_owned();
            transition.set_accepted = true;
        }
    }

    Ok(transition)
}

/// Extract a bounded (<= 500 chars) memory summary from a note's title and description/summary.
pub fn build_note_memory_summary(title: &str, body: Option<&str>) -> String {
    let clean_title = title.trim();
    let clean_body = body.map(str::trim).unwrap_or("");
    let combined = if clean_body.is_empty() {
        clean_title.to_owned()
    } else if clean_title.is_empty() {
        clean_body.to_owned()
    } else {
        format!("{clean_title}: {clean_body}")
    };
    let single_line = combined.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&single_line, MAX_NOTE_MEMORY_SUMMARY_CHARS)
}

/// Truncate a string to at most `max_chars` Unicode scalar values.
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}
