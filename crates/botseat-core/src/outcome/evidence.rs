//! 5-tier evidence credibility evaluation, deliverable 1x task review guard,
//! progressive-disclosure prereview validation, and server-authoritative decision options (`FP-040`, `FP-042`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::enums::{EvidenceCredibility, ReviewResult, VerificationMethod, WorkItemExecutorType};
use crate::error::CoreError;
use crate::fsm::outcome::pass_is_supported;
use crate::outcome::errors::OutcomeErrors;
use crate::outcome::plan::WorkItemNature;

/// Valid decision reason codes allowed from execution agents (`docs/api-and-state-machines.md` §2.2).
pub const VALID_DECISION_REASON_CODES: &[&str] = &[
    "ambiguous_requirement",
    "scope_exceeded",
    "credential_access_required",
    "missed_schedule",
    "external_result_unknown",
    "blocked_dependency",
];

/// Valid server-authoritative decision resolution effects (`FP-040` Req 3.4).
pub const VALID_RESOLUTION_EFFECTS: &[&str] = &[
    "plan_only",
    "scope_change",
    "acceptance_change",
    "cancel_branch",
    "manual_action",
];

/// Server-frozen option specification stored in `outcome_decisions.options`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FrozenDecisionOption {
    pub option_id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    pub resolution_effect: String,
    #[serde(default)]
    pub contract_snapshot: Option<Value>,
    #[serde(default)]
    pub manual_action_snapshot: Option<Value>,
    /// Privileged server-only field; NEVER accepted from agent tools or client resolve requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_grant: Option<Value>,
}

/// Sanitized decision options ready to freeze in `outcome_decisions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedDecisionOptions {
    pub options: Vec<FrozenDecisionOption>,
    pub truncated_option_count: usize,
}

/// Validate and freeze 1..=4 decision options submitted by an agent or scheduler (`FP-040` Req 3.1).
/// - Validates `reason_code`
/// - Truncates options beyond 4 and records `truncated_option_count`
/// - Strips any `credential_grant` when `allow_server_credential_grant == false`
/// - Enforces snapshot requirements for `scope_change`, `acceptance_change`, and `manual_action`
pub fn sanitize_and_freeze_decision_options(
    reason_code: &str,
    raw_options: Vec<FrozenDecisionOption>,
    allow_server_credential_grant: bool,
) -> Result<SanitizedDecisionOptions, CoreError> {
    if !VALID_DECISION_REASON_CODES.contains(&reason_code) {
        return Err(OutcomeErrors::invalid_request(format!(
            "Unsupported decision reasonCode '{reason_code}'"
        )));
    }
    if raw_options.is_empty() {
        return Err(OutcomeErrors::invalid_request(
            "Decision must specify at least 1 option",
        ));
    }

    let truncated_option_count = raw_options.len().saturating_sub(4);
    let mut frozen = Vec::with_capacity(raw_options.len().min(4));
    let mut seen_ids = std::collections::BTreeSet::new();

    for mut opt in raw_options.into_iter().take(4) {
        if opt.option_id.trim().is_empty() || opt.label.trim().is_empty() {
            return Err(OutcomeErrors::invalid_request(
                "Decision option must have non-empty optionId and label",
            ));
        }
        if !seen_ids.insert(opt.option_id.clone()) {
            return Err(OutcomeErrors::invalid_request(format!(
                "Duplicate decision optionId '{}'",
                opt.option_id
            )));
        }
        if !VALID_RESOLUTION_EFFECTS.contains(&opt.resolution_effect.as_str()) {
            return Err(OutcomeErrors::invalid_request(format!(
                "Invalid resolutionEffect '{}'",
                opt.resolution_effect
            )));
        }
        if matches!(
            opt.resolution_effect.as_str(),
            "scope_change" | "acceptance_change"
        ) && opt.contract_snapshot.is_none()
        {
            return Err(OutcomeErrors::invalid_request(format!(
                "Decision option '{}' with effect '{}' requires contractSnapshot",
                opt.option_id, opt.resolution_effect
            )));
        }
        if opt.resolution_effect == "manual_action" && opt.manual_action_snapshot.is_none() {
            return Err(OutcomeErrors::invalid_request(format!(
                "Decision option '{}' with effect 'manual_action' requires manualActionSnapshot",
                opt.option_id
            )));
        }
        if !allow_server_credential_grant {
            opt.credential_grant = None;
        }
        frozen.push(opt);
    }

    Ok(SanitizedDecisionOptions {
        options: frozen,
        truncated_option_count,
    })
}

/// Validate a single criterion review submission (`POST /api/v0/outcomes/:id/reviews`).
pub fn validate_criterion_review_submission(
    criterion_id: Uuid,
    required: bool,
    verification_method: VerificationMethod,
    result: ReviewResult,
    linked_evidence_credibilities: &[EvidenceCredibility],
    user_confirmed: bool,
    waived_by_approved_successor: bool,
) -> Result<(), CoreError> {
    match result {
        ReviewResult::Pass => {
            if required
                && !pass_is_supported(
                    verification_method,
                    linked_evidence_credibilities,
                    user_confirmed,
                )
            {
                return Err(OutcomeErrors::evidence_missing(
                    criterion_id,
                    "PASS requires deterministic/human/external evidence or explicit human_review confirmation",
                ));
            }
            Ok(())
        }
        ReviewResult::WaivedByApprovedChange => {
            if !waived_by_approved_successor {
                return Err(OutcomeErrors::review_incomplete(
                    "WAIVED_BY_APPROVED_CHANGE requires an approved successor contract revision waiving this criterion",
                    serde_json::json!({ "criterionId": criterion_id }),
                ));
            }
            Ok(())
        }
        ReviewResult::Fail | ReviewResult::Unverified => Ok(()),
    }
}

/// Evaluate whether all required acceptance criteria are satisfied for final acceptance.
#[derive(Debug, Clone)]
pub struct CriterionAcceptanceRecord {
    pub criterion_id: Uuid,
    pub required: bool,
    pub verification_method: VerificationMethod,
    pub latest_result: Option<ReviewResult>,
    pub user_confirmed: bool,
    pub evidence_credibilities: Vec<EvidenceCredibility>,
    pub waived_by_approved_successor: bool,
}

pub fn required_criteria_satisfied(records: &[CriterionAcceptanceRecord]) -> Result<(), CoreError> {
    for rec in records {
        if !rec.required {
            continue;
        }
        match rec.latest_result {
            Some(ReviewResult::Pass) => {
                if !pass_is_supported(
                    rec.verification_method,
                    &rec.evidence_credibilities,
                    rec.user_confirmed,
                ) {
                    return Err(OutcomeErrors::evidence_missing(
                        rec.criterion_id,
                        "PASS requires deterministic/human/external evidence or explicit human_review confirmation",
                    ));
                }
            }
            Some(ReviewResult::WaivedByApprovedChange) => {
                if !rec.waived_by_approved_successor {
                    return Err(OutcomeErrors::review_incomplete(
                        "WAIVED_BY_APPROVED_CHANGE requires an approved successor revision",
                        serde_json::json!({ "criterionId": rec.criterion_id }),
                    ));
                }
            }
            _ => {
                return Err(OutcomeErrors::review_incomplete(
                    "All required acceptance criteria must PASS or be validly waived",
                    serde_json::json!({ "criterionId": rec.criterion_id }),
                ));
            }
        }
    }
    Ok(())
}

/// Validate deliverable task-level review rejection (`ReviewTaskResult`) (`FP-042` Req 5.2).
/// - Action tasks and Human tasks MUST NEVER be rejected automatically (`400 review_not_rejectable`).
/// - Each deliverable work item may be rejected at most once (`409 review_reject_exhausted`).
pub fn validate_task_review_rejection(
    executor_type: WorkItemExecutorType,
    nature: WorkItemNature,
    previous_rejection_count: u32,
    findings: &[String],
) -> Result<(), CoreError> {
    if executor_type == WorkItemExecutorType::Human || nature == WorkItemNature::Action {
        return Err(OutcomeErrors::review_not_rejectable(
            "Action and human work items cannot be automatically rejected by task review",
        ));
    }
    if previous_rejection_count >= 1 {
        return Err(OutcomeErrors::review_reject_exhausted(
            "Deliverable work item has already been rejected once",
        ));
    }
    if findings.is_empty() || findings.iter().all(|f| f.trim().is_empty()) {
        return Err(OutcomeErrors::invalid_request(
            "Task review rejection must include at least one concrete finding",
        ));
    }
    Ok(())
}

/// Criterion recommendation emitted by `SubmitPrereview`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PrereviewCriterionSuggestion {
    pub criterion_id: Uuid,
    /// `likely_pass` | `likely_fail` | `unclear`
    pub verdict: String,
    #[serde(default)]
    pub rationale: Option<String>,
}

/// Progressive-disclosure prereview payload (`FP-042` Req 5.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PrereviewReport {
    #[serde(default)]
    pub headline: Option<String>,
    #[serde(default)]
    pub bullets: Vec<String>,
    #[serde(default)]
    pub charts: Vec<Value>,
    #[serde(default)]
    pub attention: Vec<String>,
    #[serde(default)]
    pub criteria: Vec<PrereviewCriterionSuggestion>,
}

/// Validate progressive-disclosure bounds on `SubmitPrereview`:
/// - Either a single headline (<= 50 chars) or 2..=5 bullets (each <= 30 chars)
/// - At most 2 charts
/// - Criterion verdicts must be `likely_pass` / `likely_fail` / `unclear`
pub fn validate_prereview_report(report: &PrereviewReport) -> Result<(), CoreError> {
    let has_headline = report
        .headline
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let has_bullets = !report.bullets.is_empty();

    if !has_headline && !has_bullets {
        return Err(OutcomeErrors::prereview_incomplete(
            "Prereview must include a headline (<= 50 chars) or 2..=5 bullets (<= 30 chars each)",
        ));
    }
    if let Some(h) = report.headline.as_deref().map(str::trim)
        && !h.is_empty()
        && h.chars().count() > 50
    {
        return Err(OutcomeErrors::prereview_incomplete(
            "Prereview headline exceeds 50 characters",
        ));
    }
    if has_bullets {
        if !(2..=5).contains(&report.bullets.len()) {
            return Err(OutcomeErrors::prereview_incomplete(
                "Prereview bullets must contain between 2 and 5 items",
            ));
        }
        for b in &report.bullets {
            if b.trim().is_empty() || b.trim().chars().count() > 30 {
                return Err(OutcomeErrors::prereview_incomplete(
                    "Each prereview bullet must be non-empty and <= 30 characters",
                ));
            }
        }
    }
    if report.charts.len() > 2 {
        return Err(OutcomeErrors::prereview_incomplete(
            "Prereview supports at most 2 traceable charts",
        ));
    }
    for c in &report.criteria {
        if !matches!(
            c.verdict.as_str(),
            "likely_pass" | "likely_fail" | "unclear"
        ) {
            return Err(OutcomeErrors::prereview_incomplete(format!(
                "Invalid prereview verdict '{}'",
                c.verdict
            )));
        }
    }
    Ok(())
}
