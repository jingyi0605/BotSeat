//! HTTP REST routes for Unified Outcome Inbox & Server-Authoritative Decision Cards (`FP-040`).

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{
    ContractRevisionStatus, DecisionStatus, JobQueueName, WorkItemExecutorType,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::library::OutcomeInboxCursor;
use botseat_core::models::{
    EnqueueJob, OutcomeContractRevision, OutcomeCriterion, OutcomeHumanActionCard, OutcomeWorkItem,
};
use botseat_core::outcome::{
    ContractDraft, FrozenDecisionOption, OutcomeErrors, compute_contract_hash,
    detect_contract_conflicts,
};
use botseat_db::{JobQueueRepo, OutcomeEventMeta, OutcomeInboxQuery, OutcomeRepo};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::outcome::owner::{
    assert_outcome_acceptance_authority, fetch_outcome_or_not_found, outcome_write_idempotent,
    require_outcome_owner,
};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InboxQueryParams {
    pub status: Option<String>,
    pub category: Option<String>,
    pub limit: Option<i64>,
    pub cursor: Option<String>,
}

/// Request payload for `POST /api/v0/decisions/:id/resolve`.
/// Notice: intentionally contains NO `resolutionEffect` or `credentialGrant` fields;
/// even if a client sends extra JSON fields, serde ignores them and the server reads ONLY
/// the frozen option stored in `outcome_decisions.options`.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveDecisionRequest {
    pub option_id: Option<String>,
    pub custom_text: Option<String>,
    pub expected_contract_revision: i32,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WithdrawDecisionRequest {
    pub reason: Option<String>,
    pub client_request_id: String,
}

/// `GET /api/v0/outcome-inbox`
pub async fn get_global_inbox_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<InboxQueryParams>,
) -> ApiResult<Response> {
    query_inbox_common(&state, &auth, None, q).await
}

/// `GET /api/v0/outcomes/:id/inbox`
pub async fn get_outcome_inbox_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(outcome_id): Path<Uuid>,
    Query(q): Query<InboxQueryParams>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, outcome_id).await?;
    query_inbox_common(&state, &auth, Some(outcome_id), q).await
}

async fn query_inbox_common(
    state: &AppState,
    auth: &AuthContext,
    outcome_id: Option<Uuid>,
    q: InboxQueryParams,
) -> ApiResult<Response> {
    let status = q.status.unwrap_or_else(|| "pending".to_owned());
    if !matches!(status.as_str(), "pending" | "completed" | "all") {
        return Err(ApiError::from(OutcomeErrors::invalid_outcome_inbox_query(
            "status must be pending, completed, or all",
        )));
    }
    if let Some(lim) = q.limit
        && !(1..=100).contains(&lim)
    {
        return Err(ApiError::from(OutcomeErrors::invalid_outcome_inbox_query(
            "limit must be between 1 and 100",
        )));
    }
    if let Some(cat) = q.category.as_deref()
        && !matches!(
            cat,
            "decision_pending"
                | "acceptance_pending"
                | "human_action_pending"
                | "completed"
                | "delegation_pending"
                | "delegation_delivery_pending"
        )
    {
        return Err(ApiError::from(OutcomeErrors::invalid_outcome_inbox_query(
            format!("Invalid inbox category '{cat}'"),
        )));
    }

    let cursor = match q.cursor.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(OutcomeInboxCursor::decode(raw.trim())?),
        _ => None,
    };

    let repo = OutcomeRepo::new(state.pool.clone());
    let page = repo
        .query_outcome_inbox(&OutcomeInboxQuery {
            owner_id: auth.user_id.clone(),
            enterprise_id: auth.enterprise_id.clone(),
            outcome_id,
            status,
            category: q.category,
            cursor,
            limit: q.limit.unwrap_or(30),
        })
        .await?;

    Ok((StatusCode::OK, Json(page)).into_response())
}

/// `GET / POST /api/v0/decisions/:id` — idempotently transitions `open` -> `presented`.
pub async fn present_decision_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(decision_id): Path<Uuid>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let existing = repo
        .get_decision(decision_id)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::decision_not_found()))?;
    let _ = require_outcome_owner(&state, &auth, existing.outcome_id).await?;

    let mut tx = state.pool.begin().await?;
    OutcomeRepo::lock_outcome_in_tx(&mut tx, existing.outcome_id).await?;
    let presented = OutcomeRepo::present_decision_in_tx(&mut tx, decision_id)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::decision_not_found()))?;
    tx.commit().await?;

    Ok((StatusCode::OK, Json(presented)).into_response())
}

/// `POST /api/v0/decisions/:id/resolve` — server-authoritative resolution executing ONLY
/// the frozen option's `resolutionEffect` (`plan_only`, `scope_change`, `acceptance_change`,
/// `cancel_branch`, `manual_action`). Supports no-work-item tracked outcome decisions.
pub async fn resolve_decision_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(decision_id): Path<Uuid>,
    Json(req): Json<ResolveDecisionRequest>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let initial = repo
        .get_decision(decision_id)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::decision_not_found()))?;
    let outcome = fetch_outcome_or_not_found(&state, initial.outcome_id).await?;
    assert_outcome_acceptance_authority(&auth, &headers, &outcome)?;

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:decision:resolve:{decision_id}");

    outcome_write_idempotent(&state.pool, &scope, &req.client_request_id, &canonical, || async {
        let mut tx = state.pool.begin().await?;
        OutcomeRepo::lock_outcome_in_tx(&mut tx, initial.outcome_id).await?;
        if let Some(wid) = initial.work_item_id {
            OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wid]).await?;
        }

        let decision = OutcomeRepo::get_decision_in_tx(&mut tx, decision_id)
            .await?
            .ok_or_else(|| ApiError::from(OutcomeErrors::decision_not_found()))?;
        let current_outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, decision.outcome_id)
            .await?
            .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;

        // Check expiration first
        if decision.status == DecisionStatus::Expired
            || decision.expires_at.is_some_and(|exp| exp <= Utc::now())
        {
            sqlx::query("UPDATE outcome_decisions SET status = 'expired' WHERE id = $1")
                .bind(decision_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Err(ApiError::conflict(
                "decision_expired",
                "Decision card has expired and cannot be resolved",
            ));
        }

        if matches!(
            decision.status,
            DecisionStatus::Resolved | DecisionStatus::Withdrawn
        ) {
            return Err(ApiError::conflict(
                "decision_already_resolved",
                format!("Decision is already '{}'", decision.status.as_str()),
            ));
        }

        if req.expected_contract_revision != current_outcome.current_contract_revision {
            return Err(ApiError::from(OutcomeErrors::contract_revision_conflict(
                format!(
                    "Expected contractRevision {}, but current is {}",
                    req.expected_contract_revision, current_outcome.current_contract_revision
                ),
            )));
        }

        let frozen_options: Vec<FrozenDecisionOption> =
            serde_json::from_value(decision.options.clone()).unwrap_or_default();

        // Match option strictly against server-frozen options
        let chosen: Option<FrozenDecisionOption> = if let Some(ref opt_id) = req.option_id {
            let matched = frozen_options
                .iter()
                .find(|o| o.option_id == *opt_id)
                .cloned()
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_decision_option",
                        format!("Option '{opt_id}' is not in the server-frozen option set"),
                    )
                })?;
            Some(matched)
        } else if req
            .custom_text
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
        {
            // Custom text falls back strictly to non-privileged `plan_only`
            None
        } else {
            return Err(ApiError::from(OutcomeErrors::invalid_request(
                "Either optionId or customText must be provided",
            )));
        };

        let effect = chosen
            .as_ref()
            .map(|o| o.resolution_effect.as_str())
            .unwrap_or("plan_only");

        let mut effect_result = json!({ "effect": effect });
        let mut wake_work_item = false;

        match effect {
            "plan_only" => {
                if let Some(wid) = decision.work_item_id {
                    // P1-2: Explicit handling for `missed_schedule` options:
                    // - `run_now`: clear `scheduled_at` and mark `missed_schedule_approved` so dispatch runs immediately without re-triggering grace check
                    // - `wait_for_reschedule`: keep queued with `status_reason = 'awaiting_reschedule'` (NEVER cancel!) until owner updates schedule
                    if decision.reason_code == "missed_schedule"
                        && req.option_id.as_deref() == Some("run_now")
                    {
                        sqlx::query(
                            r#"
                            UPDATE outcome_work_items
                            SET status = 'queued',
                                status_reason = 'missed_schedule_approved',
                                scheduled_at = NULL,
                                updated_at = now()
                            WHERE id = $1
                            "#,
                        )
                        .bind(wid)
                        .execute(&mut *tx)
                        .await?;
                        wake_work_item = true;
                        effect_result = json!({
                            "effect": effect,
                            "missedScheduleAction": "run_now",
                            "workItemId": wid,
                        });
                    } else if decision.reason_code == "missed_schedule" {
                        // P1-2 & R-3: Both `wait_for_reschedule` and `customText` on a `missed_schedule`
                        // decision park the work item as `queued` + `awaiting_reschedule` (never cancelling
                        // and never re-enqueueing dispatch in a loop until owner updates schedule).
                        let _ = OutcomeRepo::update_work_item_status_in_tx(
                            &mut tx,
                            wid,
                            "queued",
                            Some("awaiting_reschedule"),
                            false,
                            false,
                        )
                        .await?;
                        wake_work_item = false;
                        effect_result = json!({
                            "effect": effect,
                            "missedScheduleAction": req.option_id.as_deref().unwrap_or("wait_for_reschedule"),
                            "workItemId": wid,
                        });
                    } else {
                        let _ = OutcomeRepo::update_work_item_status_in_tx(
                            &mut tx,
                            wid,
                            "queued",
                            Some("decision_resolved"),
                            false,
                            false,
                        )
                        .await?;
                        wake_work_item = true;
                    }
                }
            }
            "scope_change" | "acceptance_change" => {
                let snapshot = chosen
                    .as_ref()
                    .and_then(|o| o.contract_snapshot.clone())
                    .ok_or_else(|| {
                        ApiError::bad_request(
                            "decision_option_snapshot_missing",
                            "Frozen option lacks required contractSnapshot",
                        )
                    })?;
                let draft: ContractDraft = serde_json::from_value(snapshot).map_err(|e| {
                    ApiError::bad_request(
                        "invalid_request",
                        format!("Invalid frozen contractSnapshot: {e}"),
                    )
                })?;
                let conflicts = detect_contract_conflicts(&draft)?;
                let hash = compute_contract_hash(&draft);
                let latest =
                    OutcomeRepo::get_latest_contract_revision_in_tx(&mut tx, current_outcome.id)
                        .await?;
                let next_num = latest.as_ref().map(|r| r.revision + 1).unwrap_or(1);
                let new_rev_id = new_uuid_v7();
                let now = Utc::now();

                let new_rev = OutcomeContractRevision {
                    id: new_rev_id,
                    outcome_id: current_outcome.id,
                    revision: next_num,
                    status: ContractRevisionStatus::PendingApproval,
                    plan_mode: "contract_plan".to_owned(),
                    goal_statement: draft.goal_statement.clone(),
                    deliverables: json!({
                        "title": draft.title,
                        "goal": draft.goal,
                        "boundaries": draft.boundaries,
                        "budget": draft.budget,
                        "executionBotId": draft.execution_bot_id.or(current_outcome.lead_bot_id),
                        "sourceDecisionId": decision_id,
                        "createdBy": auth.user_id,
                        "contentHash": hash,
                        "conflicts": conflicts,
                    }),
                    approved_by: None,
                    approved_at: None,
                    created_at: now,
                };
                OutcomeRepo::insert_contract_revision_in_tx(&mut tx, &new_rev).await?;
                for c in &draft.criteria {
                    OutcomeRepo::insert_criterion_in_tx(
                        &mut tx,
                        &OutcomeCriterion {
                            id: new_uuid_v7(),
                            contract_revision_id: new_rev_id,
                            ordinal: c.ordinal,
                            statement: c.statement.trim().to_owned(),
                            required: c.required,
                            verification_method: c.verification_method,
                            evidence_required: c.evidence_required,
                            created_at: now,
                        },
                    )
                    .await?;
                }
                effect_result = json!({
                    "effect": effect,
                    "createdContractRevisionId": new_rev_id,
                    "createdContractRevision": next_num,
                });
            }
            "cancel_branch" => {
                if let Some(wid) = decision.work_item_id {
                    let _ = OutcomeRepo::update_work_item_status_in_tx(
                        &mut tx,
                        wid,
                        "cancelled",
                        Some("cancelled_by_decision"),
                        false,
                        true,
                    )
                    .await?;
                }
            }
            "manual_action" => {
                let card_snap = chosen
                    .as_ref()
                    .and_then(|o| o.manual_action_snapshot.clone())
                    .ok_or_else(|| {
                        ApiError::bad_request(
                            "decision_option_snapshot_missing",
                            "Frozen option lacks manualActionSnapshot",
                        )
                    })?;
                let human_wi_id = new_uuid_v7();
                let now = Utc::now();
                let next_ord: i32 = sqlx::query_scalar(
                    "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM outcome_work_items WHERE contract_revision_id = $1",
                )
                .bind(decision.contract_revision_id)
                .fetch_one(&mut *tx)
                .await?;
                let purpose = card_snap
                    .get("purpose")
                    .and_then(Value::as_str)
                    .unwrap_or("Manual owner action required")
                    .to_owned();
                let title = card_snap
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or(&purpose)
                    .to_owned();

                let human_wi = OutcomeWorkItem {
                    id: human_wi_id,
                    outcome_id: current_outcome.id,
                    contract_revision_id: decision.contract_revision_id,
                    ordinal: next_ord,
                    plan_key: format!("human_dec_{}", &human_wi_id.simple().to_string()[..8]),
                    bot_id: None,
                    executor_type: WorkItemExecutorType::Human,
                    kind: "human_action".to_owned(),
                    title,
                    instructions: Some(purpose.clone()),
                    status: "ready".to_owned(),
                    status_reason: Some("requested_by_decision".to_owned()),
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
                };
                OutcomeRepo::insert_work_item_in_tx(&mut tx, &human_wi).await?;
                OutcomeRepo::insert_human_action_card_in_tx(
                    &mut tx,
                    &OutcomeHumanActionCard {
                        work_item_id: human_wi_id,
                        purpose: purpose.clone(),
                        prerequisites: card_snap
                            .get("prerequisites")
                            .cloned()
                            .unwrap_or_else(|| json!([])),
                        steps: card_snap.get("steps").cloned().unwrap_or_else(|| json!([])),
                        input_fields: card_snap
                            .get("inputFields")
                            .cloned()
                            .unwrap_or_else(|| json!([])),
                        evidence_requirements: card_snap
                            .get("evidenceRequirements")
                            .cloned()
                            .unwrap_or_else(|| json!([])),
                        references_json: card_snap
                            .get("references")
                            .cloned()
                            .unwrap_or_else(|| json!([])),
                        requested_by_work_item_id: decision.work_item_id,
                        source_decision_id: Some(decision_id),
                        draft: None,
                        started_by: None,
                        started_at: None,
                        updated_at: now,
                    },
                )
                .await?;

                if let Some(req_wid) = decision.work_item_id {
                    let _ = OutcomeRepo::update_work_item_status_in_tx(
                        &mut tx,
                        req_wid,
                        "waiting_human",
                        Some("awaiting_human_action"),
                        false,
                        false,
                    )
                    .await?;
                }
                OutcomeRepo::emit_outcome_event_in_tx(
                    &mut tx,
                    &OutcomeEventMeta {
                        internal_topic: event_topics::OUTCOME_HUMAN_ACTION_REQUIRED,
                        outcome_id: current_outcome.id,
                        contract_revision: Some(current_outcome.current_contract_revision),
                        work_item_id: Some(human_wi_id),
                        run_id: None,
                        actor_id: &auth.user_id,
                        correlation_id: None,
                        idempotency_key: Some(&req.client_request_id),
                        payload: json!({
                            "humanWorkItemId": human_wi_id,
                            "sourceDecisionId": decision_id,
                            "purpose": purpose,
                        }),
                    },
                )
                .await?;
                effect_result = json!({
                    "effect": effect,
                    "humanWorkItemId": human_wi_id,
                });
            }
            _ => {}
        }

        let resolution_payload = json!({
            "optionId": req.option_id,
            "customText": req.custom_text,
            "resolutionEffect": effect,
            "effectResult": effect_result,
            "resolvedBy": auth.user_id,
        });
        let resolved = OutcomeRepo::resolve_decision_in_tx(
            &mut tx,
            decision_id,
            &auth.user_id,
            &resolution_payload,
        )
        .await?;

        // Recompute outcome status (for both standard and tracked outcomes)
        if current_outcome.kind == botseat_core::enums::OutcomeKind::Tracked
            && current_outcome.status == "decision_pending"
        {
            let mut upd = current_outcome.clone();
            upd.status = "running".to_owned();
            let _ = OutcomeRepo::save_outcome_in_tx(&mut tx, &upd, None).await?;
        } else {
            let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                &mut tx,
                current_outcome.id,
                &auth.user_id,
            )
            .await?;
        }

        OutcomeRepo::emit_outcome_event_in_tx(
            &mut tx,
            &OutcomeEventMeta {
                internal_topic: event_topics::OUTCOME_DECISION_RESOLVED,
                outcome_id: current_outcome.id,
                contract_revision: Some(current_outcome.current_contract_revision),
                work_item_id: decision.work_item_id,
                run_id: decision.run_id,
                actor_id: &auth.user_id,
                correlation_id: None,
                idempotency_key: Some(&req.client_request_id),
                payload: resolution_payload.clone(),
            },
        )
        .await?;
        if wake_work_item {
            let mut job = EnqueueJob::new(
                JobQueueName::Outcome,
                json!({
                    "kind": "dispatch_work_items",
                    "outcomeId": current_outcome.id,
                    "contractRevisionId": decision.contract_revision_id,
                    "actorId": auth.user_id,
                }),
            );
            job.dedupe_key = Some(format!("outcome-wake-dec:{decision_id}"));
            JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;
        }

        tx.commit().await?;
        state.wakeup.notify();
        if matches!(effect, "scope_change" | "acceptance_change") {
            state.outcome_briefs.warm(&state.pool, decision.outcome_id);
        }

        Ok((
            StatusCode::OK,
            json!({
                "decision": resolved,
                "resolutionEffect": effect,
                "effectResult": effect_result,
            }),
        ))
    })
    .await
}

/// `POST /api/v0/decisions/:id/withdraw`
pub async fn withdraw_decision_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(decision_id): Path<Uuid>,
    Json(req): Json<WithdrawDecisionRequest>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let initial = repo
        .get_decision(decision_id)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::decision_not_found()))?;
    let _ = require_outcome_owner(&state, &auth, initial.outcome_id).await?;

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:decision:withdraw:{decision_id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, initial.outcome_id).await?;
            let current = OutcomeRepo::get_decision_in_tx(&mut tx, decision_id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::decision_not_found()))?;

            if matches!(
                current.status,
                DecisionStatus::Resolved | DecisionStatus::Withdrawn | DecisionStatus::Expired
            ) {
                return Err(ApiError::conflict(
                    "decision_already_resolved",
                    format!("Decision is already '{}'", current.status.as_str()),
                ));
            }

            let withdrawn = OutcomeRepo::withdraw_decision_in_tx(&mut tx, decision_id).await?;
            let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(
                &mut tx,
                initial.outcome_id,
                &auth.user_id,
            )
            .await?;

            OutcomeRepo::emit_outcome_event_in_tx(
                &mut tx,
                &OutcomeEventMeta {
                    internal_topic: event_topics::OUTCOME_DECISION_CLOSED,
                    outcome_id: initial.outcome_id,
                    contract_revision: None,
                    work_item_id: current.work_item_id,
                    run_id: current.run_id,
                    actor_id: &auth.user_id,
                    correlation_id: None,
                    idempotency_key: Some(&req.client_request_id),
                    payload: json!({
                        "decisionId": decision_id,
                        "status": "withdrawn",
                        "reason": req.reason,
                    }),
                },
            )
            .await?;
            tx.commit().await?;
            state.wakeup.notify();

            Ok((
                StatusCode::OK,
                serde_json::to_value(&withdrawn).unwrap_or(json!({})),
            ))
        },
    )
    .await
}
