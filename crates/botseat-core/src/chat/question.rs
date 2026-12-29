//! Pure state machine for interactive Question Card atomic lifecycle (`FP-031`, `design.md` §4.2.1).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Terminal dismissal reasons on an unanswered Question Card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuestionDismissalReason {
    #[serde(rename = "moved-on")]
    MovedOn,
    #[serde(rename = "dismissed")]
    Dismissed,
    #[serde(rename = "superseded")]
    Superseded,
}

impl QuestionDismissalReason {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::MovedOn => "moved-on",
            Self::Dismissed => "dismissed",
            Self::Superseded => "superseded",
        }
    }
}

/// Authoritative Question Card lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuestionCardState {
    Open,
    Answered(Value),
    Dismissed(QuestionDismissalReason),
}

impl QuestionCardState {
    /// Parse current card state from `channel_messages.metadata`.
    pub fn from_metadata(meta: &Value) -> Option<Self> {
        let widget = meta.get("widget").or_else(|| {
            if meta.get("type").and_then(Value::as_str) == Some("question") {
                Some(meta)
            } else {
                None
            }
        })?;
        let is_question = widget
            .get("kind")
            .or_else(|| widget.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|k| k == "question");
        if !is_question {
            return None;
        }
        if let Some(resp) = widget.get("respondedValue")
            && !resp.is_null()
        {
            return Some(Self::Answered(resp.clone()));
        }
        if let Some(reason_str) = widget.get("widgetDismissalReason").and_then(Value::as_str) {
            let reason = match reason_str {
                "moved-on" => QuestionDismissalReason::MovedOn,
                "dismissed" => QuestionDismissalReason::Dismissed,
                "superseded" => QuestionDismissalReason::Superseded,
                _ => QuestionDismissalReason::Dismissed,
            };
            return Some(Self::Dismissed(reason));
        }
        Some(Self::Open)
    }

    pub fn is_open(&self) -> bool {
        matches!(self, Self::Open)
    }
}

/// Deterministic outcome of attempting to settle a Question Card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionMutationOutcome {
    pub new_state: QuestionCardState,
    /// True if this call performed the winning state transition (false for stale/duplicate replays).
    pub transitioned: bool,
    /// True ONLY when an `Open` card transitioned to `Answered` and must wake the Bot once.
    pub should_wake_bot: bool,
}

/// Evaluate `POST /widget-response` under the per-channel advisory lock.
/// Terminal cards (`Answered` / `Dismissed`) are never reopened and never trigger a second wakeup.
pub fn evaluate_question_response(
    current: &QuestionCardState,
    response_value: Value,
) -> QuestionMutationOutcome {
    match current {
        QuestionCardState::Open => QuestionMutationOutcome {
            new_state: QuestionCardState::Answered(response_value),
            transitioned: true,
            should_wake_bot: true,
        },
        already_terminal => QuestionMutationOutcome {
            new_state: already_terminal.clone(),
            transitioned: false,
            should_wake_bot: false,
        },
    }
}

/// Evaluate `POST /widget-dismiss`, ordinary message (`moved-on`), or new card (`superseded`).
/// Never wakes the Bot.
pub fn evaluate_question_dismiss(
    current: &QuestionCardState,
    reason: QuestionDismissalReason,
) -> QuestionMutationOutcome {
    match current {
        QuestionCardState::Open => QuestionMutationOutcome {
            new_state: QuestionCardState::Dismissed(reason),
            transitioned: true,
            should_wake_bot: false,
        },
        already_terminal => QuestionMutationOutcome {
            new_state: already_terminal.clone(),
            transitioned: false,
            should_wake_bot: false,
        },
    }
}

/// Format a non-secret Question Card `respondedValue` (`string`, `string[]`, or JSON scalar)
/// into a compact, human-readable summary for Bot wake prompts and transcript history.
pub fn format_question_response_value(value: &Value) -> String {
    match value {
        Value::String(s) => s.trim().to_owned(),
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|item| match item {
                    Value::String(s) => s.trim().to_owned(),
                    other => other.to_string(),
                })
                .filter(|s| !s.is_empty())
                .collect();
            parts.join(", ")
        }
        other => other.to_string(),
    }
}

/// Build strictly redacted, allowlisted status annotations for settled interactive cards
/// stored in `channel_messages.metadata` (Question, Approval, External Draft, iMessage Send).
/// Never includes plaintext secrets, credentials, or raw form values.
pub fn format_card_status_annotations(metadata: &Value) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(resp) = metadata
        .get("widget")
        .and_then(|w| w.get("respondedValue"))
        .filter(|v| !v.is_null())
    {
        let formatted = format_question_response_value(resp);
        if !formatted.is_empty() {
            notes.push(format!("[Question answered: {formatted}]"));
        }
    }
    if let Some(card_state) = metadata
        .get("cardState")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "pending")
    {
        let card_type = metadata
            .get("cardType")
            .or_else(|| metadata.get("type"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if card_type == "external-draft" {
            notes.push(format!("[External draft status: {card_state}]"));
        } else if card_type == "imessage-send" {
            notes.push(format!("[iMessage send status: {card_state}]"));
        } else if let Some(approval_id) = metadata
            .get("approvalId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            notes.push(format!(
                "[Approval card status: {card_state} (approvalId: {approval_id})]"
            ));
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn enforces_single_terminal_transition_and_single_bot_wake() {
        let open = QuestionCardState::Open;

        let win = evaluate_question_response(&open, json!("Option A"));
        assert!(win.transitioned);
        assert!(win.should_wake_bot);
        assert_eq!(
            win.new_state,
            QuestionCardState::Answered(json!("Option A"))
        );

        // Duplicate response from stale client must not wake bot or overwrite
        let replay = evaluate_question_response(&win.new_state, json!("Option B"));
        assert!(!replay.transitioned);
        assert!(!replay.should_wake_bot);
        assert_eq!(
            replay.new_state,
            QuestionCardState::Answered(json!("Option A"))
        );

        // Dismiss on open card never wakes bot
        let dis = evaluate_question_dismiss(&open, QuestionDismissalReason::Dismissed);
        assert!(dis.transitioned);
        assert!(!dis.should_wake_bot);

        // Response after dismiss is ignored and never wakes bot
        let late_resp = evaluate_question_response(&dis.new_state, json!("Option A"));
        assert!(!late_resp.transitioned);
        assert!(!late_resp.should_wake_bot);
        assert_eq!(
            late_resp.new_state,
            QuestionCardState::Dismissed(QuestionDismissalReason::Dismissed)
        );
    }

    #[test]
    fn formats_question_values_and_card_status_annotations() {
        assert_eq!(
            format_question_response_value(&json!("  Option A  ")),
            "Option A"
        );
        assert_eq!(
            format_question_response_value(&json!(["Opt A", "Opt B"])),
            "Opt A, Opt B"
        );

        assert_eq!(
            format_card_status_annotations(&json!({
                "widget": { "respondedValue": ["Opt A", "Opt B"] }
            })),
            vec!["[Question answered: Opt A, Opt B]"]
        );
        assert_eq!(
            format_card_status_annotations(&json!({
                "type": "credential-read-approval",
                "approvalId": "01999999-0000-7000-8000-000000000001",
                "cardState": "approved"
            })),
            vec![
                "[Approval card status: approved (approvalId: 01999999-0000-7000-8000-000000000001)]"
            ]
        );
        assert_eq!(
            format_card_status_annotations(&json!({
                "cardType": "external-draft",
                "cardState": "sent"
            })),
            vec!["[External draft status: sent]"]
        );
        assert_eq!(
            format_card_status_annotations(&json!({
                "cardType": "imessage-send",
                "cardState": "dismissed"
            })),
            vec!["[iMessage send status: dismissed]"]
        );
        assert!(
            format_card_status_annotations(&json!({
                "cardType": "external-draft",
                "cardState": "pending"
            }))
            .is_empty()
        );
    }
}
