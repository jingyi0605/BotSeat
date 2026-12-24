//! Ownership guards, independent acceptance authority guard, enterprise model-override guard,
//! idempotent `outcome_write` wrapper, and full `OutcomeDetail` view assembly.

use std::collections::HashSet;
use std::future::Future;

use axum::Json;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{
    ContractRevisionStatus, OutcomeKind, SettingsNamespace, SpaceType, WorkItemExecutorType,
};
use botseat_core::ids::{sha256_hex, validate_client_request_id};
use botseat_core::models::{Outcome, OutcomeContractRevision, OutcomeWorkItem};
use botseat_core::outcome::{OutcomeErrors, is_work_item_satisfied};
use botseat_core::task_overview::{
    TaskPolicy, WorkItemDisplayState, derive_work_item_display_state, is_overdue,
};
use botseat_core::{OwnershipGuard, SpacePolicyGuard};
use botseat_db::{IdempotencyAcquire, IdempotencyRepo, IdentityRepo, OutcomeRepo};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const DEFAULT_IDEMPOTENCY_TTL_SECS: i64 = 86_400;

/// Fetch an Outcome without owner filtering (used by acceptance/approval routes that immediately
/// enforce `assert_outcome_acceptance_authority` -> `403 outcome_acceptance_forbidden`).
pub async fn fetch_outcome_or_not_found(state: &AppState, outcome_id: Uuid) -> ApiResult<Outcome> {
    let repo = OutcomeRepo::new(state.pool.clone());
    repo.get_outcome(outcome_id)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))
}

/// Enforce that the authenticated caller owns the requested Outcome (`design.md` §1.3, `P2-1`).
/// For regular read/write routes, non-owners receive `404 outcome_not_found` so cross-user
/// existence is not leaked; `403 outcome_acceptance_forbidden` is reserved strictly for
/// acceptance/approval authority checks (`assert_outcome_acceptance_authority`).
pub async fn require_outcome_owner(
    state: &AppState,
    auth: &AuthContext,
    outcome_id: Uuid,
) -> ApiResult<Outcome> {
    let outcome = fetch_outcome_or_not_found(state, outcome_id).await?;
    if outcome.owner_id != auth.user_id {
        return Err(ApiError::from(OutcomeErrors::outcome_not_found()));
    }
    Ok(outcome)
}

/// Enforce independent Outcome acceptance/approval authority (`FP-042` Req 5.4, `design.md` §6.3):
/// - Rejects any Bot actor (`!auth.is_owner` or `x-botseat-actor-kind: bot`)
/// - Rejects any successor who only received the Bot via handover (`x-botseat-via-bot-handover-only: true`)
/// - Rejects any user whose `user_id != outcome.owner_id`
///
/// All violations return strictly `403 outcome_acceptance_forbidden`.
pub fn assert_outcome_acceptance_authority(
    auth: &AuthContext,
    headers: &HeaderMap,
    outcome: &Outcome,
) -> ApiResult<()> {
    let is_bot_actor = !auth.is_owner
        || headers
            .get("x-botseat-actor-kind")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("bot"));
    let via_bot_handover_only = headers
        .get("x-botseat-via-bot-handover-only")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE"));

    OwnershipGuard::check_outcome_acceptance(
        &auth.user_id,
        &outcome.owner_id,
        is_bot_actor,
        via_bot_handover_only,
    )?;
    Ok(())
}

/// Reject custom model overrides inside Enterprise spaces with `403 enterprise_model_managed_by_hub`.
pub fn assert_model_override_allowed(
    auth: &AuthContext,
    model_override: Option<&str>,
) -> ApiResult<()> {
    if auth.space_type == SpaceType::Enterprise
        && model_override.is_some_and(|s| !s.trim().is_empty())
    {
        SpacePolicyGuard::check_model_config_write(&auth.space_context())?;
    }
    Ok(())
}

/// Check `system_settings(namespace = 'features').outcomeDispatchEnabled` (defaults to `true`).
/// When explicitly set to `false`, returns `503 outcome_dispatch_disabled`.
pub async fn assert_outcome_dispatch_enabled(pool: &PgPool) -> ApiResult<()> {
    let id_repo = IdentityRepo::new(pool.clone());
    if let Some(setting) = id_repo.get_setting(SettingsNamespace::Features).await?
        && setting
            .value
            .get("outcomeDispatchEnabled")
            .and_then(Value::as_bool)
            == Some(false)
    {
        return Err(ApiError::from(OutcomeErrors::outcome_dispatch_disabled()));
    }
    Ok(())
}

/// Load runtime `TaskPolicy` from `system_settings(namespace = 'tasks')`.
pub async fn load_task_policy(pool: &PgPool) -> TaskPolicy {
    let id_repo = IdentityRepo::new(pool.clone());
    match id_repo.get_setting(SettingsNamespace::Tasks).await {
        Ok(Some(setting)) => TaskPolicy::from_setting_value(Some(&setting.value)),
        _ => TaskPolicy::default(),
    }
}

/// Standard idempotent write wrapper (`design.md` §2.3.1):
/// - Validates `clientRequestId` (8..=200 visible ASCII)
/// - Checks `idempotency_keys` under `(scope, client_request_id)`
/// - Returns cached response on identical replay
/// - Returns `409 idempotency_conflict` on payload hash mismatch
/// - Returns `409 request_in_progress` when concurrent identical request is in-flight
pub async fn outcome_write_idempotent<F, Fut>(
    pool: &PgPool,
    scope: &str,
    client_request_id: &str,
    canonical_request: &Value,
    exec: F,
) -> ApiResult<Response>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = ApiResult<(StatusCode, Value)>>,
{
    validate_client_request_id(client_request_id)?;
    let req_bytes = serde_json::to_vec(canonical_request).unwrap_or_default();
    let req_hash = sha256_hex(&req_bytes);

    let idem = IdempotencyRepo::new(pool.clone());
    match idem
        .begin(
            scope,
            client_request_id,
            &req_hash,
            DEFAULT_IDEMPOTENCY_TTL_SECS,
        )
        .await?
    {
        IdempotencyAcquire::Completed {
            response_status,
            response_body,
        } => {
            let status = response_status
                .and_then(|s| StatusCode::from_u16(s as u16).ok())
                .unwrap_or(StatusCode::OK);
            let body = response_body.unwrap_or_else(|| json!({}));
            Ok((status, Json(body)).into_response())
        }
        IdempotencyAcquire::InProgress => Err(ApiError::from(OutcomeErrors::request_in_progress())),
        IdempotencyAcquire::HashConflict => {
            Err(ApiError::from(OutcomeErrors::idempotency_conflict()))
        }
        IdempotencyAcquire::Acquired { lease_stamp } => match exec().await {
            Ok((status, body)) => {
                let _ = idem
                    .complete(
                        scope,
                        client_request_id,
                        lease_stamp,
                        status.as_u16() as i32,
                        &body,
                    )
                    .await;
                Ok((status, Json(body)).into_response())
            }
            Err(err) => {
                let status_u16 = err.status_code().as_u16() as i32;
                let _ = idem
                    .fail(
                        scope,
                        client_request_id,
                        lease_stamp,
                        status_u16,
                        &json!({ "failed": true }),
                    )
                    .await;
                Err(err)
            }
        },
    }
}

/// Serialize an `Outcome` row into the canonical camelCase summary JSON.
pub fn outcome_summary_json(o: &Outcome) -> Value {
    let now = Utc::now();
    let finished = matches!(o.status.as_str(), "accepted" | "cancelled" | "archived");
    json!({
        "id": o.id,
        "ownerId": o.owner_id,
        "ownerUserId": o.owner_user_id,
        "enterpriseId": o.enterprise_id,
        "kind": o.kind.as_str(),
        "status": o.status,
        "urgency": o.urgency,
        "executor": o.executor,
        "botId": o.lead_bot_id,
        "leadBotId": o.lead_bot_id,
        "channelId": o.channel_id,
        "title": o.title,
        "summary": o.summary,
        "description": o.metadata.get("description"),
        "revision": o.revision,
        "currentContractRevision": o.current_contract_revision,
        "dueAt": o.due_at,
        "scheduledAt": o.metadata.get("scheduledAt"),
        "prepareAt": o.metadata.get("prepareAt"),
        "followUpAt": o.metadata.get("followUpAt"),
        "snoozeUntil": o.metadata.get("snoozeUntil"),
        "tags": o.metadata.get("tags").cloned().unwrap_or_else(|| json!([])),
        "attachments": o.metadata.get("attachments").cloned().unwrap_or_else(|| json!([])),
        "parentOutcomeId": o.metadata.get("parentOutcomeId"),
        "triageStatus": o.metadata.get("triageStatus"),
        "syncToMemory": o.metadata.get("syncToMemory").and_then(Value::as_bool).unwrap_or(false),
        "budget": o.metadata.get("budget"),
        "isOverdue": is_overdue(o.due_at, finished, now),
        "acceptedAt": o.accepted_at,
        "archivedAt": o.archived_at,
        "createdAt": o.created_at,
        "updatedAt": o.updated_at,
    })
}

/// Whether a standard Outcome's latest planning attempt failed before any proposal existed.
fn planning_failed(o: &Outcome, latest_planner_status: Option<&str>) -> bool {
    o.kind == OutcomeKind::Standard
        && o.status == "draft"
        && latest_planner_status == Some("failed")
}

/// Attach list-level contract facts to a summary JSON object: the revision number of a
/// proposal still awaiting approval (`null` when none) and the latest planner state.
/// The aggregate `status` is left untouched so older clients keep their semantics.
pub fn insert_contract_facts(
    summary: &mut Value,
    o: &Outcome,
    pending_revision: Option<i32>,
    latest_planner_status: Option<&str>,
) {
    if let Some(obj) = summary.as_object_mut() {
        obj.insert(
            "pendingContractRevision".to_owned(),
            json!(pending_revision),
        );
        obj.insert(
            "planningFailed".to_owned(),
            json!(planning_failed(o, latest_planner_status)),
        );
        obj.insert(
            "planningActive".to_owned(),
            json!(matches!(latest_planner_status, Some("queued" | "running"))),
        );
    }
}

fn revision_json(rev: &OutcomeContractRevision) -> Value {
    json!({
        "id": rev.id,
        "revision": rev.revision,
        "status": rev.status.as_str(),
        "planMode": rev.plan_mode,
        "goalStatement": rev.goal_statement,
        "deliverables": rev.deliverables,
        "approvedBy": rev.approved_by,
        "approvedAt": rev.approved_at,
        "createdAt": rev.created_at,
    })
}

// Plan keys are unique only within a single contract revision.
pub(super) fn satisfied_work_keys(items: &[OutcomeWorkItem]) -> HashSet<(Uuid, &str)> {
    items
        .iter()
        .filter(|w| is_work_item_satisfied(&w.status))
        .map(|w| (w.contract_revision_id, w.plan_key.as_str()))
        .collect()
}

pub(super) fn work_display_state(
    work: &OutcomeWorkItem,
    satisfied: &HashSet<(Uuid, &str)>,
    now: chrono::DateTime<Utc>,
) -> WorkItemDisplayState {
    let blocked = work.depends_on.as_array().is_some_and(|deps| {
        deps.iter()
            .filter_map(Value::as_str)
            .any(|key| !satisfied.contains(&(work.contract_revision_id, key)))
    });
    derive_work_item_display_state(
        work.executor_type,
        &work.status,
        work.status_reason.as_deref(),
        work.scheduled_at,
        blocked,
        now,
    )
}

/// Build full `OutcomeDetail` JSON aggregating current revision, criteria, work items
/// (with read-time derived `displayState`), decisions, outputs, evidence, and reviews.
pub async fn build_outcome_detail(pool: &PgPool, o: &Outcome) -> ApiResult<Value> {
    let repo = OutcomeRepo::new(pool.clone());
    let revisions = repo.list_contract_revisions(o.id).await?;
    let active_rev = revisions
        .iter()
        .find(|r| r.revision == o.current_contract_revision)
        .or_else(|| revisions.last());

    let (criteria_json, evidence_json, reviews_json, current_rev_json) =
        if let Some(rev) = active_rev {
            let criteria = repo.list_criteria_for_revision(rev.id).await?;
            let evidence = repo.list_evidence_for_revision(rev.id).await?;
            let reviews = repo.list_reviews_for_revision(rev.id).await?;
            (
                serde_json::to_value(&criteria).unwrap_or_else(|_| json!([])),
                serde_json::to_value(&evidence).unwrap_or_else(|_| json!([])),
                serde_json::to_value(&reviews).unwrap_or_else(|_| json!([])),
                Some(revision_json(rev)),
            )
        } else {
            (json!([]), json!([]), json!([]), None)
        };

    let work_items = repo.list_work_items_for_outcome(o.id, None, None).await?;
    let satisfied_keys = satisfied_work_keys(&work_items);
    let now = Utc::now();

    let work_items_json: Vec<Value> = work_items
        .iter()
        .map(|w| {
            let display_state = work_display_state(w, &satisfied_keys, now);
            let finished = match w.executor_type {
                WorkItemExecutorType::Human => {
                    matches!(w.status.as_str(), "accepted" | "cancelled")
                }
                _ => matches!(w.status.as_str(), "completed" | "failed" | "cancelled"),
            };
            json!({
                "id": w.id,
                "outcomeId": w.outcome_id,
                "contractRevisionId": w.contract_revision_id,
                "ordinal": w.ordinal,
                "planKey": w.plan_key,
                "botId": w.bot_id,
                "executorType": w.executor_type.as_str(),
                "kind": w.kind,
                "title": w.title,
                "instructions": w.instructions,
                "status": w.status,
                "displayState": display_state,
                "statusReason": w.status_reason,
                "progress": w.progress,
                "retryCount": w.retry_count,
                "dependsOn": w.depends_on,
                "scheduledAt": w.scheduled_at,
                "startedAt": w.started_at,
                "completedAt": w.completed_at,
                "isOverdue": is_overdue(o.due_at, finished, now),
                "createdAt": w.created_at,
                "updatedAt": w.updated_at,
            })
        })
        .collect();

    let decisions = repo.list_decisions_for_outcome(o.id).await?;
    let outputs = repo.list_outputs_for_outcome(o.id).await?;

    // The newest revision may be a proposal awaiting approval while the previously approved
    // revision keeps running. Expose it in the same snapshot so clients approve exactly it.
    let pending = revisions
        .last()
        .filter(|r| r.status == ContractRevisionStatus::PendingApproval);
    let proposal_json = match pending {
        Some(rev) if active_rev.map(|a| a.id) != Some(rev.id) => {
            let criteria = repo.list_criteria_for_revision(rev.id).await?;
            let mut value = revision_json(rev);
            if let Some(obj) = value.as_object_mut() {
                obj.insert(
                    "criteria".to_owned(),
                    serde_json::to_value(&criteria).unwrap_or_else(|_| json!([])),
                );
            }
            value
        }
        _ => Value::Null,
    };
    let (planner_status, prereview_turn_id) = repo
        .get_thread_flags(o.id, active_rev.map(|r| r.id))
        .await?;

    let mut base = outcome_summary_json(o);
    insert_contract_facts(
        &mut base,
        o,
        pending.map(|r| r.revision),
        planner_status.as_deref(),
    );
    if let Some(obj) = base.as_object_mut() {
        obj.insert("proposal".to_owned(), proposal_json);
        obj.insert("prereviewTurnId".to_owned(), json!(prereview_turn_id));
        obj.insert("contractRevision".to_owned(), json!(current_rev_json));
        obj.insert("revisionsCount".to_owned(), json!(revisions.len()));
        obj.insert("criteria".to_owned(), criteria_json);
        obj.insert("workItems".to_owned(), json!(work_items_json));
        obj.insert(
            "decisions".to_owned(),
            serde_json::to_value(&decisions).unwrap_or_else(|_| json!([])),
        );
        obj.insert(
            "outputs".to_owned(),
            serde_json::to_value(&outputs).unwrap_or_else(|_| json!([])),
        );
        obj.insert("evidence".to_owned(), evidence_json);
        obj.insert("reviews".to_owned(), reviews_json);
    }

    Ok(base)
}
