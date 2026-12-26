//! HTTP REST routes for 5-tier Credibility Reviews, Prereview Adoption, Final Acceptance,
//! Rework, and Todo Auto-Accept Rules (`FP-042`).

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{EvidenceCredibility, JobQueueName, ReviewResult, WorkItemExecutorType};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    EnqueueJob, OutcomeAutoAcceptRule, OutcomeEvidence, OutcomeReview, OutcomeWorkItem,
};
use botseat_core::outcome::{
    CriterionAcceptanceRecord, OutcomeErrors, PrereviewReport, required_criteria_satisfied,
    validate_criterion_review_submission,
};
use botseat_db::{JobQueueRepo, OutcomeEventMeta, OutcomeRepo};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::outcome::owner::{
    assert_outcome_acceptance_authority, build_outcome_detail, fetch_outcome_or_not_found,
    outcome_write_idempotent,
};
use crate::state::AppState;

// ============================================================================
// Request DTOs
// ============================================================================

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewOwnerEvidenceInput {
    pub criterion_id: Uuid,
    pub source_type: Option<String>,
    pub source_ref: Option<String>,
    pub content_summary: String,
    pub content_hash: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CriterionReviewInput {
    pub criterion_id: Uuid,
    pub result: ReviewResult,
    #[serde(default)]
    pub evidence_ids: Vec<Uuid>,
    #[serde(default)]
    pub user_confirmed: bool,
    pub comment: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitOutcomeReviewRequest {
    pub expected_revision: i32,
    pub results: Vec<CriterionReviewInput>,
    #[serde(default)]
    pub new_evidence: Vec<NewOwnerEvidenceInput>,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptPrereviewRequest {
    pub expected_revision: i32,
    pub turn_id: Uuid,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecideOutcomeAcceptanceRequest {
    /// `approve` | `reject`
    pub decision: String,
    /// Required criteria the owner explicitly confirms with the final decision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirmed_criterion_ids: Vec<Uuid>,
    pub reason: Option<String>,
    pub expected_revision: i32,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeReworkRequest {
    pub criterion_ids: Vec<Uuid>,
    pub comment: String,
    pub expected_revision: i32,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAutoAcceptRuleRequest {
    pub name: String,
    pub routine_id: Option<Uuid>,
    pub bot_id: Option<Uuid>,
    pub source_kind: Option<String>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAutoAcceptRuleRequest {
    pub name: Option<String>,
    pub routine_id: Option<Option<Uuid>>,
    pub bot_id: Option<Option<Uuid>>,
    pub source_kind: Option<Option<String>>,
    pub enabled: Option<bool>,
}

// ============================================================================
// Handlers
// ============================================================================

/// `POST /api/v0/outcomes/:id/reviews`
pub async fn submit_outcome_reviews_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<SubmitOutcomeReviewRequest>,
) -> ApiResult<Response> {
    let outcome = fetch_outcome_or_not_found(&state, id).await?;
    assert_outcome_acceptance_authority(&auth, &headers, &outcome)?;
    if req.results.is_empty() {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "results must contain at least one criterion review",
        )));
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:reviews:{id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;

            let current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if current.revision != req.expected_revision {
                return Err(ApiError::from(OutcomeErrors::review_revision_conflict(
                    format!(
                        "Expected revision {}, current is {}",
                        req.expected_revision, current.revision
                    ),
                )));
            }

            let rev = OutcomeRepo::get_approved_contract_revision_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| {
                    ApiError::from(OutcomeErrors::contract_revision_not_approved(
                        "Reviews require an approved contract revision",
                    ))
                })?;

            let criteria = OutcomeRepo::list_criteria_for_revision_in_tx(&mut tx, rev.id).await?;
            let crit_map: HashMap<Uuid, _> = criteria.iter().map(|c| (c.id, c)).collect();

            // Insert any owner-supplied new evidence with `credibility = human_confirmed`
            let now = Utc::now();
            let mut new_ev_by_crit: HashMap<Uuid, Vec<(Uuid, EvidenceCredibility)>> =
                HashMap::new();
            for ev_in in &req.new_evidence {
                if !crit_map.contains_key(&ev_in.criterion_id) {
                    return Err(ApiError::from(OutcomeErrors::invalid_request(format!(
                        "newEvidence criterionId '{}' does not belong to current contract revision",
                        ev_in.criterion_id
                    ))));
                }
                let ev_id = new_uuid_v7();
                OutcomeRepo::insert_evidence_in_tx(
                    &mut tx,
                    &OutcomeEvidence {
                        id: ev_id,
                        outcome_id: id,
                        contract_revision_id: rev.id,
                        criterion_id: ev_in.criterion_id,
                        work_item_id: None,
                        output_id: None,
                        run_id: None,
                        source_type: ev_in
                            .source_type
                            .clone()
                            .unwrap_or_else(|| "owner_review".to_owned()),
                        source_ref: ev_in.source_ref.clone(),
                        content_summary: Some(ev_in.content_summary.clone()),
                        content_hash: ev_in.content_hash.clone(),
                        credibility: EvidenceCredibility::HumanConfirmed,
                        created_at: now,
                    },
                )
                .await?;
                new_ev_by_crit
                    .entry(ev_in.criterion_id)
                    .or_default()
                    .push((ev_id, EvidenceCredibility::HumanConfirmed));
            }

            let all_evidence =
                OutcomeRepo::list_evidence_for_revision_in_tx(&mut tx, rev.id).await?;
            let ev_by_id: HashMap<Uuid, EvidenceCredibility> =
                all_evidence.iter().map(|e| (e.id, e.credibility)).collect();

            for r_in in &req.results {
                let crit = crit_map.get(&r_in.criterion_id).ok_or_else(|| {
                    ApiError::from(OutcomeErrors::invalid_request(format!(
                        "criterionId '{}' not found in current approved revision",
                        r_in.criterion_id
                    )))
                })?;

                // Collect credibilities from referenced evidence IDs + existing criterion evidence + newly added evidence
                let mut linked_ids: Vec<Uuid> = r_in.evidence_ids.clone();
                let mut credibilities: Vec<EvidenceCredibility> = Vec::new();
                if linked_ids.is_empty() {
                    for ev in all_evidence.iter().filter(|e| e.criterion_id == crit.id) {
                        linked_ids.push(ev.id);
                        credibilities.push(ev.credibility);
                    }
                } else {
                    for eid in &linked_ids {
                        if let Some(&cred) = ev_by_id.get(eid) {
                            credibilities.push(cred);
                        }
                    }
                }
                if let Some(added) = new_ev_by_crit.get(&crit.id) {
                    for (eid, cred) in added {
                        if !linked_ids.contains(eid) {
                            linked_ids.push(*eid);
                        }
                        credibilities.push(*cred);
                    }
                }

                let waived_ok = if r_in.result == ReviewResult::WaivedByApprovedChange {
                    OutcomeRepo::has_approved_waiver_in_successor_in_tx(
                        &mut tx,
                        id,
                        rev.revision,
                        crit.ordinal,
                        &crit.statement,
                    )
                    .await?
                } else {
                    false
                };

                validate_criterion_review_submission(
                    crit.id,
                    crit.required,
                    crit.verification_method,
                    r_in.result,
                    &credibilities,
                    r_in.user_confirmed,
                    waived_ok,
                )?;

                OutcomeRepo::insert_review_in_tx(
                    &mut tx,
                    &OutcomeReview {
                        id: new_uuid_v7(),
                        outcome_id: id,
                        contract_revision_id: rev.id,
                        criterion_id: crit.id,
                        sequence: 1,
                        result: r_in.result,
                        evidence_ids: json!(linked_ids),
                        user_confirmed: r_in.user_confirmed,
                        comment: r_in.comment.clone(),
                        reviewed_by: auth.user_id.clone(),
                        reviewed_at: now,
                    },
                )
                .await?;
            }

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_REVIEW_RECORDED,
                    outcome_id: id,
                    contract_revision: Some(rev.revision),
                    work_item_id: None,
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({ "reviewedCount": req.results.len() }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            let refreshed = OutcomeRepo::new(state.pool.clone())
                .get_outcome(id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            let detail = build_outcome_detail(&state.pool, &refreshed).await?;
            Ok((StatusCode::OK, detail))
        },
    )
    .await
}

/// `POST /api/v0/outcomes/:id/reviews/adopt-prereview`
pub async fn adopt_prereview_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<AdoptPrereviewRequest>,
) -> ApiResult<Response> {
    let outcome = fetch_outcome_or_not_found(&state, id).await?;
    assert_outcome_acceptance_authority(&auth, &headers, &outcome)?;

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:adopt-prereview:{id}:{}", req.turn_id);

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;

            let current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if current.revision != req.expected_revision {
                return Err(ApiError::from(OutcomeErrors::prereview_stale(
                    "Outcome revision changed since prereview was generated",
                )));
            }

            let rev = OutcomeRepo::get_approved_contract_revision_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| {
                    ApiError::from(OutcomeErrors::contract_revision_not_approved(
                        "No approved contract revision",
                    ))
                })?;

            let repo = OutcomeRepo::new(state.pool.clone());
            let turn = repo.get_turn(req.turn_id).await?.ok_or_else(|| {
                ApiError::from(OutcomeErrors::prereview_stale("Prereview turn not found"))
            })?;

            // Check turn belongs to this outcome's reviewer thread and matches current contract revision
            let turn_rev_id = turn
                .payload
                .get("contractRevisionId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            if turn.purpose != "review" || turn_rev_id != Some(rev.id) {
                return Err(ApiError::from(OutcomeErrors::prereview_stale(
                    "Prereview turn does not belong to the current approved contract revision",
                )));
            }

            // Check if any work item completed AFTER the prereview turn -> stale
            let newer_items: i64 = sqlx::query_scalar(
                r#"
            SELECT COUNT(*)::bigint
            FROM outcome_work_items
            WHERE contract_revision_id = $1
              AND completed_at IS NOT NULL
              AND completed_at > $2
            "#,
            )
            .bind(rev.id)
            .bind(turn.created_at)
            .fetch_one(&mut *tx)
            .await?;
            if newer_items > 0 {
                return Err(ApiError::from(OutcomeErrors::prereview_stale(
                    "Work item results changed after prereview was produced",
                )));
            }

            let report: PrereviewReport = turn
                .payload
                .get("result")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .ok_or_else(|| {
                    ApiError::from(OutcomeErrors::prereview_incomplete(
                        "Prereview turn does not contain a valid report payload",
                    ))
                })?;

            let likely_pass: Vec<_> = report
                .criteria
                .iter()
                .filter(|c| c.verdict == "likely_pass")
                .collect();
            if likely_pass.is_empty() {
                return Err(ApiError::from(OutcomeErrors::prereview_incomplete(
                    "Prereview has no likely_pass criteria to adopt",
                )));
            }

            let criteria = OutcomeRepo::list_criteria_for_revision_in_tx(&mut tx, rev.id).await?;
            let crit_map: HashMap<Uuid, _> = criteria.iter().map(|c| (c.id, c)).collect();
            let all_evidence =
                OutcomeRepo::list_evidence_for_revision_in_tx(&mut tx, rev.id).await?;
            let now = Utc::now();

            let mut adopted_count = 0usize;
            for suggestion in likely_pass {
                let Some(crit) = crit_map.get(&suggestion.criterion_id) else {
                    continue;
                };
                let ev_for_crit: Vec<_> = all_evidence
                    .iter()
                    .filter(|e| e.criterion_id == crit.id)
                    .collect();
                let ev_ids: Vec<Uuid> = ev_for_crit.iter().map(|e| e.id).collect();
                let creds: Vec<EvidenceCredibility> =
                    ev_for_crit.iter().map(|e| e.credibility).collect();

                validate_criterion_review_submission(
                    crit.id,
                    crit.required,
                    crit.verification_method,
                    ReviewResult::Pass,
                    &creds,
                    true,
                    false,
                )?;

                OutcomeRepo::insert_review_in_tx(
                    &mut tx,
                    &OutcomeReview {
                        id: new_uuid_v7(),
                        outcome_id: id,
                        contract_revision_id: rev.id,
                        criterion_id: crit.id,
                        sequence: 1,
                        result: ReviewResult::Pass,
                        evidence_ids: json!(ev_ids),
                        user_confirmed: true,
                        comment: Some(format!("Adopted from prereview turn {}", req.turn_id)),
                        reviewed_by: auth.user_id.clone(),
                        reviewed_at: now,
                    },
                )
                .await?;
                adopted_count += 1;
            }

            OutcomeRepo::emit_outcome_event_in_tx(
            &mut tx,
            &OutcomeEventMeta {
                internal_topic: event_topics::OUTCOME_REVIEW_RECORDED,
                outcome_id: id,
                contract_revision: Some(rev.revision),
                work_item_id: None,
                run_id: None,
                actor_id: &auth.user_id,
                correlation_id: None,
                idempotency_key: Some(&req.client_request_id),
                payload: json!({ "adoptedFromTurnId": req.turn_id, "adoptedCount": adopted_count }),
            },
        )
        .await?;
            tx.commit().await?;
            state.wakeup.notify();

            let detail = build_outcome_detail(&state.pool, &current).await?;
            Ok((StatusCode::OK, detail))
        },
    )
    .await
}

/// `POST /api/v0/outcomes/:id/acceptance` — final owner acceptance (`approve`) or full rework (`reject`).
pub async fn decide_outcome_acceptance_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<DecideOutcomeAcceptanceRequest>,
) -> ApiResult<Response> {
    let outcome = fetch_outcome_or_not_found(&state, id).await?;
    assert_outcome_acceptance_authority(&auth, &headers, &outcome)?;
    if !matches!(req.decision.as_str(), "approve" | "reject") {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "decision must be 'approve' or 'reject'",
        )));
    }
    if req.decision == "reject"
        && req
            .reason
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
    {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "reject decision requires a non-empty reason",
        )));
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:acceptance:{id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;

            let mut current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if current.revision != req.expected_revision {
                return Err(ApiError::from(OutcomeErrors::outcome_revision_conflict(
                    req.expected_revision,
                    current.revision,
                )));
            }
            if matches!(current.status.as_str(), "accepted" | "cancelled") {
                return Err(ApiError::from(OutcomeErrors::outcome_terminal(
                    "Outcome is already in a terminal state",
                )));
            }

            let rev = OutcomeRepo::get_approved_contract_revision_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| {
                    ApiError::from(OutcomeErrors::contract_revision_not_approved(
                        "Outcome requires an approved contract revision",
                    ))
                })?;

            if req.decision == "reject" {
                let reason = req.reason.clone().unwrap_or_default();
                let rework_id =
                    create_rework_work_item_in_tx(&mut tx, &current, rev.id, &reason, None).await?;

                let updated = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                    &mut tx,
                    id,
                    &auth.user_id,
                )
                .await?;
                OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &OutcomeEventMeta {
                        internal_topic: event_topics::OUTCOME_WORK_ITEM_CREATED,
                        outcome_id: id,
                        contract_revision: Some(rev.revision),
                        work_item_id: Some(rework_id),
                        run_id: None,
                        actor_id: &auth.user_id,
                        correlation_id: None,
                        idempotency_key: Some(&req.client_request_id),
                        payload: json!({ "kind": "rework", "reason": reason }),
                    },
                )
                .await?;
                enqueue_dispatch_in_tx(
                    &mut tx,
                    id,
                    rev.id,
                    &auth.user_id,
                    &format!("rework-{rework_id}"),
                )
                .await?;
                tx.commit().await?;
                state.wakeup.notify();

                let detail = build_outcome_detail(&state.pool, &updated).await?;
                return Ok((StatusCode::ACCEPTED, detail));
            }

            // `approve`: check zero blocking work items / open decisions / unfinished human cards
            let work_items =
                OutcomeRepo::list_work_items_for_revision_in_tx(&mut tx, rev.id).await?;
            let unfinished_items = work_items.iter().any(|w| match w.executor_type {
                WorkItemExecutorType::Human => {
                    !matches!(w.status.as_str(), "accepted" | "cancelled")
                }
                _ => !matches!(w.status.as_str(), "completed" | "failed" | "cancelled"),
            });
            let open_decisions: i64 = sqlx::query_scalar(
                r#"
            SELECT COUNT(*)::bigint
            FROM outcome_decisions
            WHERE outcome_id = $1
              AND status IN ('open', 'presented')
              AND (expires_at IS NULL OR expires_at > now())
            "#,
            )
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            if unfinished_items || open_decisions > 0 {
                return Err(ApiError::conflict(
                    "outcome_has_blocking_work",
                    "Cannot accept Outcome while work items, human cards, or decisions remain open",
                ));
            }

            // Verify all required acceptance criteria meet 5-tier credibility rules
            let criteria = OutcomeRepo::list_criteria_for_revision_in_tx(&mut tx, rev.id).await?;
            let mut latest_reviews =
                OutcomeRepo::latest_reviews_for_revision_in_tx(&mut tx, rev.id).await?;
            let all_evidence =
                OutcomeRepo::list_evidence_for_revision_in_tx(&mut tx, rev.id).await?;

            let mut confirmed: HashSet<_> = req.confirmed_criterion_ids.iter().copied().collect();
            if !confirmed.is_empty() && current.status != "review_pending" {
                return Err(ApiError::from(OutcomeErrors::review_revision_conflict(
                    "This outcome is no longer awaiting review",
                )));
            }
            let mut new_review_ids = Vec::new();
            let mut records = Vec::with_capacity(criteria.len());
            for c in &criteria {
                // Only fill missing verdicts. A stale click must never replace a
                // failure or a waiver. Independent verification still requires evidence.
                if c.required && confirmed.remove(&c.id)
                    && latest_reviews.get(&c.id).is_none_or(|r| r.result == ReviewResult::Unverified)
                {
                    let linked: Vec<_> = all_evidence.iter()
                        .filter(|e| e.criterion_id == c.id && e.credibility.can_independently_support_pass())
                        .map(|e| e.id).collect();
                    let confirmation = OutcomeRepo::insert_review_in_tx(&mut tx, &OutcomeReview {
                        id: new_uuid_v7(),
                        outcome_id: id,
                        contract_revision_id: rev.id,
                        criterion_id: c.id,
                        sequence: 1,
                        result: ReviewResult::Pass,
                        evidence_ids: json!(linked),
                        user_confirmed: true,
                        comment: None,
                        reviewed_by: auth.user_id.clone(),
                        reviewed_at: Utc::now(),
                    }).await?;
                    new_review_ids.push(confirmation.id);
                    latest_reviews.insert(c.id, confirmation);
                }
                let latest = latest_reviews.get(&c.id);
                let creds: Vec<EvidenceCredibility> = all_evidence
                    .iter()
                    .filter(|e| e.criterion_id == c.id)
                    .map(|e| e.credibility)
                    .collect();
                let waived_ok =
                    if latest.is_some_and(|r| r.result == ReviewResult::WaivedByApprovedChange) {
                        OutcomeRepo::has_approved_waiver_in_successor_in_tx(
                            &mut tx,
                            id,
                            rev.revision,
                            c.ordinal,
                            &c.statement,
                        )
                        .await?
                    } else {
                        false
                    };

                records.push(CriterionAcceptanceRecord {
                    criterion_id: c.id,
                    required: c.required,
                    verification_method: c.verification_method,
                    latest_result: latest.map(|r| r.result),
                    user_confirmed: latest.is_some_and(|r| r.user_confirmed),
                    evidence_credibilities: creds,
                    waived_by_approved_successor: waived_ok,
                });
            }

            if !confirmed.is_empty() {
                return Err(ApiError::from(OutcomeErrors::review_revision_conflict("Review criteria changed")));
            }
            required_criteria_satisfied(&records)?;
            if !new_review_ids.is_empty() {
                OutcomeRepo::emit_outcome_event_in_tx(&mut tx, &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_REVIEW_RECORDED,
                    outcome_id: id,
                    contract_revision: Some(rev.revision),
                    work_item_id: None,
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({ "reviewedCount": new_review_ids.len(), "reviewIds": new_review_ids }),
                }).await?;
            }

            current.status = "accepted".to_owned();
            current.accepted_at = Some(Utc::now());
            let updated = OutcomeRepo::save_outcome_in_tx(&mut tx, &current, None).await?;

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_ACCEPTED,
                    outcome_id: id,
                    contract_revision: Some(rev.revision),
                    work_item_id: None,
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({
                        "acceptedAt": updated.accepted_at,
                        "contractRevision": rev.revision,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            let detail = build_outcome_detail(&state.pool, &updated).await?;
            Ok((StatusCode::OK, detail))
        },
    )
    .await
}

/// `POST /api/v0/outcomes/:id/rework` — request rework targeting specific FAIL / UNVERIFIED criteria.
pub async fn rework_outcome_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<OutcomeReworkRequest>,
) -> ApiResult<Response> {
    let outcome = fetch_outcome_or_not_found(&state, id).await?;
    assert_outcome_acceptance_authority(&auth, &headers, &outcome)?;
    if req.criterion_ids.is_empty() || req.comment.trim().is_empty() {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "Rework requires non-empty criterionIds and comment",
        )));
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:rework:{id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;

            let current = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;
            if current.revision != req.expected_revision {
                return Err(ApiError::from(OutcomeErrors::outcome_revision_conflict(
                    req.expected_revision,
                    current.revision,
                )));
            }
            let rev = OutcomeRepo::get_approved_contract_revision_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| {
                    ApiError::from(OutcomeErrors::rework_not_allowed(
                        "Rework requires an approved contract revision",
                    ))
                })?;

            let criteria = OutcomeRepo::list_criteria_for_revision_in_tx(&mut tx, rev.id).await?;
            let valid_ids: HashSet<Uuid> = criteria.iter().map(|c| c.id).collect();
            let latest_reviews =
                OutcomeRepo::latest_reviews_for_revision_in_tx(&mut tx, rev.id).await?;

            for cid in &req.criterion_ids {
                if !valid_ids.contains(cid) {
                    return Err(ApiError::from(OutcomeErrors::rework_not_allowed(format!(
                        "Criterion '{cid}' does not belong to the approved revision"
                    ))));
                }
                if let Some(latest) = latest_reviews.get(cid)
                    && !matches!(latest.result, ReviewResult::Fail | ReviewResult::Unverified)
                {
                    return Err(ApiError::from(OutcomeErrors::rework_not_allowed(format!(
                        "Rework is only allowed for FAIL or UNVERIFIED criteria (got '{}')",
                        latest.result.as_str()
                    ))));
                }
            }

            let rework_id = create_rework_work_item_in_tx(
                &mut tx,
                &current,
                rev.id,
                req.comment.trim(),
                Some(&req.criterion_ids),
            )
            .await?;

            let updated =
                OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, id, &auth.user_id)
                    .await?;
            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_WORK_ITEM_CREATED,
                    outcome_id: id,
                    contract_revision: Some(rev.revision),
                    work_item_id: Some(rework_id),
                    run_id: None,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({
                        "kind": "rework",
                        "criterionIds": req.criterion_ids,
                        "comment": req.comment,
                    }),
                },
            )
            .await?;
            enqueue_dispatch_in_tx(
                &mut tx,
                id,
                rev.id,
                &auth.user_id,
                &format!("rework-{rework_id}"),
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            let detail = build_outcome_detail(&state.pool, &updated).await?;
            Ok((StatusCode::ACCEPTED, detail))
        },
    )
    .await
}

async fn create_rework_work_item_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    outcome: &botseat_core::models::Outcome,
    contract_revision_id: Uuid,
    comment: &str,
    criterion_ids: Option<&[Uuid]>,
) -> ApiResult<Uuid> {
    let next_ord: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM outcome_work_items WHERE contract_revision_id = $1",
    )
    .bind(contract_revision_id)
    .fetch_one(&mut **tx)
    .await?;

    let wi_id = new_uuid_v7();
    let now = Utc::now();
    let instructions = match criterion_ids {
        Some(cids) if !cids.is_empty() => {
            format!("Rework requested for criteria {:?}: {}", cids, comment)
        }
        _ => format!("Rework requested: {comment}"),
    };
    OutcomeRepo::insert_work_item_in_tx(
        tx,
        &OutcomeWorkItem {
            id: wi_id,
            outcome_id: outcome.id,
            contract_revision_id,
            ordinal: next_ord,
            plan_key: format!("rework_{next_ord}_{}", &wi_id.simple().to_string()[..6]),
            bot_id: outcome.lead_bot_id,
            executor_type: WorkItemExecutorType::Agent,
            kind: "rework".to_owned(),
            title: format!("Rework: {}", outcome.title),
            instructions: Some(instructions),
            status: "queued".to_owned(),
            status_reason: Some("rework_requested".to_owned()),
            progress: 0,
            retry_count: 0,
            depends_on: json!([]),
            required_isolation_rank: 0,
            target_computer_id: None,
            desktop_required: false,
            working_directory: None,
            scheduled_at: None,
            started_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
        },
    )
    .await?;
    Ok(wi_id)
}

async fn enqueue_dispatch_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    outcome_id: Uuid,
    contract_revision_id: Uuid,
    actor_id: &str,
    dedupe_suffix: &str,
) -> ApiResult<()> {
    let mut job = EnqueueJob::new(
        JobQueueName::Outcome,
        json!({
            "kind": "dispatch_work_items",
            "outcomeId": outcome_id,
            "contractRevisionId": contract_revision_id,
            "actorId": actor_id,
        }),
    );
    job.dedupe_key = Some(format!("outcome-dispatch:{outcome_id}:{dedupe_suffix}"));
    JobQueueRepo::enqueue_deduped_in_tx(tx, &job).await?;
    Ok(())
}

// ============================================================================
// Auto-Accept Rules (`FP-042` Req 5.5)
// ============================================================================

/// `GET /api/v0/outcomes/auto-accept-rules`
pub async fn list_auto_accept_rules_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let rules = repo.list_auto_accept_rules(&auth.user_id).await?;
    Ok((StatusCode::OK, Json(json!({ "rules": rules }))).into_response())
}

/// `POST /api/v0/outcomes/auto-accept-rules`
pub async fn create_auto_accept_rule_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateAutoAcceptRuleRequest>,
) -> ApiResult<Response> {
    if req.name.trim().is_empty() {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "Rule name must not be empty",
        )));
    }
    if req.routine_id.is_none() && req.bot_id.is_none() {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "Auto-accept rule must bind routineId or botId (both cannot be null)",
        )));
    }
    let now = Utc::now();
    let repo = OutcomeRepo::new(state.pool.clone());
    let created = repo
        .insert_auto_accept_rule(&OutcomeAutoAcceptRule {
            id: new_uuid_v7(),
            owner_id: auth.user_id.clone(),
            name: req.name.trim().to_owned(),
            routine_id: req.routine_id,
            bot_id: req.bot_id,
            source_kind: req.source_kind,
            enabled: req.enabled.unwrap_or(true),
            match_count: 0,
            last_matched_at: None,
            created_at: now,
            updated_at: now,
        })
        .await?;
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

/// `PATCH /api/v0/outcomes/auto-accept-rules/:rid`
pub async fn update_auto_accept_rule_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(rid): Path<Uuid>,
    Json(req): Json<UpdateAutoAcceptRuleRequest>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let existing = repo
        .get_auto_accept_rule(rid)
        .await?
        .filter(|r| r.owner_id == auth.user_id)
        .ok_or_else(|| ApiError::not_found("auto_accept_rule_not_found", "Rule not found"))?;

    let next_routine = req.routine_id.unwrap_or(existing.routine_id);
    let next_bot = req.bot_id.unwrap_or(existing.bot_id);
    if next_routine.is_none() && next_bot.is_none() {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "Auto-accept rule must bind routineId or botId",
        )));
    }

    let updated = repo
        .update_auto_accept_rule(
            rid,
            req.name.as_deref(),
            req.routine_id,
            req.bot_id,
            req.source_kind.as_ref().map(|o| o.as_deref()),
            req.enabled,
        )
        .await?;
    Ok((StatusCode::OK, Json(updated)).into_response())
}

/// `DELETE /api/v0/outcomes/auto-accept-rules/:rid`
pub async fn delete_auto_accept_rule_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(rid): Path<Uuid>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let deleted = repo.delete_auto_accept_rule(&auth.user_id, rid).await?;
    if !deleted {
        return Err(ApiError::not_found(
            "auto_accept_rule_not_found",
            "Auto-accept rule not found",
        ));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod outcome_review_contract_tests {
    use super::*;

    #[test]
    fn mobile_adopt_prereview_contract_deserializes() {
        let turn_id = Uuid::new_v4();
        let raw = serde_json::json!({
            "expectedRevision": 4,
            "turnId": turn_id,
            "clientRequestId": "mob-adopt-123"
        })
        .to_string();
        let req: AdoptPrereviewRequest =
            serde_json::from_str(&raw).expect("mobile AdoptPrereviewRequest JSON must deserialize");
        assert_eq!(req.expected_revision, 4);
        assert_eq!(req.turn_id, turn_id);
        assert_eq!(req.client_request_id, "mob-adopt-123");
    }
}
