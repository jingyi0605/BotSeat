//! HTTP REST routes for Recovery, Reconciliation, Metrics, Attention Sampling,
//! Read-Only Brief/Results Summary, and Work Thread Observability (`FP-043`).

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{JobQueueName, WorkItemExecutorType};
use botseat_core::event_topics;
use botseat_core::ids::sha256_hex;
use botseat_core::models::EnqueueJob;
use botseat_core::outcome::OutcomeErrors;
use botseat_db::{JobQueueRepo, OutcomeEventMeta, OutcomeRepo};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::outcome::owner::{outcome_write_idempotent, require_outcome_owner};
use crate::state::AppState;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileOutcomeRequest {
    pub client_request_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeAttentionRequest {
    /// `planning` | `decision` | `review`
    pub surface: String,
    /// Strictly `0 < seconds <= 300`
    pub seconds: f64,
    pub client_request_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkThreadsQuery {
    pub archived: Option<bool>,
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptQuery {
    pub before: Option<i32>,
    pub limit: Option<i64>,
}

/// `GET /api/v0/outcomes/:id/recovery`
pub async fn get_outcome_recovery_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    let repo = OutcomeRepo::new(state.pool.clone());
    let page = repo.get_recovery_page(id, Vec::new()).await?;
    Ok((StatusCode::OK, Json(page)).into_response())
}

/// `POST /api/v0/outcomes/:id/reconcile` — idempotently reconciles interrupted/stalled agent work items
/// without replaying confirmed `run_side_effects`, increments `recoveryCount`, emits `outcome.recovered`.
pub async fn reconcile_outcome_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<ReconcileOutcomeRequest>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:reconcile:{id}");

    outcome_write_idempotent(&state.pool, &scope, &req.client_request_id, &canonical, || async {
        let mut tx = state.pool.begin().await?;
        OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;

        let mut outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
            .await?
            .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;

        let rows = sqlx::query(
            r#"
            SELECT wi.id, wi.executor_type, wi.status,
                   (SELECT r.status FROM runs r WHERE r.outcome_work_item_id = wi.id ORDER BY r.created_at DESC LIMIT 1) AS latest_run_status,
                   (SELECT r.external_side_effect_state FROM runs r WHERE r.outcome_work_item_id = wi.id ORDER BY r.created_at DESC LIMIT 1) AS side_effect_state,
                   EXISTS (
                       SELECT 1 FROM outcome_outputs oo WHERE oo.work_item_id = wi.id
                   ) AS has_output
            FROM outcome_work_items wi
            WHERE wi.outcome_id = $1
            ORDER BY wi.id ASC
            "#,
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;

        let wi_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.try_get::<Uuid, _>("id").ok())
            .collect();
        OutcomeRepo::lock_work_items_in_tx(&mut tx, &wi_ids).await?;

        let mut reconciled = Vec::new();
        for r in rows {
            let wid: Uuid = r.try_get("id")?;
            let exec_type: WorkItemExecutorType =
                r.try_get::<String, _>("executor_type")?.parse()?;
            if exec_type != WorkItemExecutorType::Agent {
                continue;
            }
            let status: String = r.try_get("status")?;
            let latest_run_status: Option<String> = r.try_get("latest_run_status")?;
            let side_effect_state: Option<String> = r.try_get("side_effect_state")?;
            let has_output: bool = r.try_get("has_output")?;

            let is_stalled = (status == "running"
                && !matches!(latest_run_status.as_deref(), Some("running")))
                || status == "retry_pending"
                || (status == "failed" && latest_run_status.as_deref() == Some("interrupted"));

            if !is_stalled {
                continue;
            }

            let target_status = if side_effect_state.as_deref() == Some("pending_verify") {
                "needs_review"
            } else if has_output && latest_run_status.as_deref() == Some("completed") {
                "completed"
            } else {
                "queued"
            };

            let _ = OutcomeRepo::update_work_item_status_in_tx(
                &mut tx,
                wid,
                target_status,
                Some("reconciled"),
                false,
                target_status == "completed",
            )
            .await?;

            // Release any expired lease for this outcome scope
            sqlx::query("DELETE FROM bot_run_leases WHERE scope = $1 AND expires_at < now()")
                .bind(format!("outcome:{id}"))
                .execute(&mut *tx)
                .await?;

            reconciled.push(wid);
        }

        let new_count = outcome
            .metadata
            .get("recoveryCount")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            + 1;
        if let Some(obj) = outcome.metadata.as_object_mut() {
            obj.insert("recoveryCount".to_owned(), json!(new_count));
            obj.insert("lastReconciledAt".to_owned(), json!(Utc::now().to_rfc3339()));
        }
        let _ = OutcomeRepo::save_outcome_in_tx(&mut tx, &outcome, None).await?;
        let _ = OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, id, &auth.user_id)
            .await?;

        OutcomeRepo::emit_outcome_event_in_tx(
            &mut tx,
            &OutcomeEventMeta {
                internal_topic: event_topics::OUTCOME_RECOVERED,
                outcome_id: id,
                contract_revision: Some(outcome.current_contract_revision),
                work_item_id: None,
                run_id: None,
                actor_id: &auth.user_id,
                correlation_id: None,
                idempotency_key: Some(&req.client_request_id),
                payload: json!({
                    "recoveryCount": new_count,
                    "reconciledWorkItemIds": reconciled,
                }),
            },
        )
        .await?;
        if !reconciled.is_empty() {
            let mut job = EnqueueJob::new(
                JobQueueName::Outcome,
                json!({
                    "kind": "dispatch_work_items",
                    "outcomeId": id,
                    "actorId": auth.user_id,
                }),
            );
            job.dedupe_key = Some(format!("outcome-reconcile:{id}:{}", req.client_request_id));
            JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;
        }
        tx.commit().await?;
        state.wakeup.notify();

        let repo = OutcomeRepo::new(state.pool.clone());
        let page = repo.get_recovery_page(id, reconciled).await?;
        Ok((StatusCode::OK, serde_json::to_value(&page).unwrap_or(json!({}))))
    })
    .await
}

/// `GET /api/v0/outcomes/:id/metrics`
pub async fn get_outcome_metrics_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    let repo = OutcomeRepo::new(state.pool.clone());
    let metrics = repo.get_outcome_metrics(id).await?;
    Ok((StatusCode::OK, Json(metrics)).into_response())
}

/// `POST /api/v0/outcomes/:id/attention` — idempotent foreground attention sample (`0 < seconds <= 300`).
pub async fn record_outcome_attention_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<OutcomeAttentionRequest>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    if !matches!(req.surface.as_str(), "planning" | "decision" | "review") {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "surface must be one of planning, decision, or review",
        )));
    }
    if !req.seconds.is_finite() || req.seconds <= 0.0 || req.seconds > 300.0 {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "seconds must satisfy 0 < seconds <= 300",
        )));
    }

    let canonical = serde_json::to_value(&req).unwrap_or_else(|_| json!({}));
    let scope = format!("outcome:attention:{id}");

    outcome_write_idempotent(
        &state.pool,
        &scope,
        &req.client_request_id,
        &canonical,
        || async {
            let mut tx = state.pool.begin().await?;
            OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;

            let mut outcome = OutcomeRepo::get_outcome_in_tx(&mut tx, id)
                .await?
                .ok_or_else(|| ApiError::from(OutcomeErrors::outcome_not_found()))?;

            let meta = outcome
                .metadata
                .as_object_mut()
                .expect("metadata is JSON object");
            let att = meta
                .entry("attentionSeconds".to_owned())
                .or_insert_with(|| json!({ "planning": 0.0, "decision": 0.0, "review": 0.0 }));
            let prev = att.get(&req.surface).and_then(Value::as_f64).unwrap_or(0.0);
            let next = ((prev + req.seconds) * 100.0).round() / 100.0;
            if let Some(att_obj) = att.as_object_mut() {
                att_obj.insert(req.surface.clone(), json!(next));
            }

            // Update metadata WITHOUT bumping outcome.revision (attention sampling is isolated from core state)
            sqlx::query("UPDATE outcomes SET metadata = $2 WHERE id = $1")
                .bind(id)
                .bind(&outcome.metadata)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;

            Ok((
                StatusCode::OK,
                json!({
                    "recorded": true,
                    "surface": req.surface,
                    "totalSeconds": next,
                }),
            ))
        },
    )
    .await
}

/// `GET /api/v0/outcomes/:id/brief` — read-only presentation brief cached by `sourceKey` in `brief_cache`.
/// Strictly isolated: NEVER modifies outcome status or writes review records.
pub async fn get_outcome_brief_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let outcome = require_outcome_owner(&state, &auth, id).await?;
    let repo = OutcomeRepo::new(state.pool.clone());
    let outputs = repo.list_outputs_for_outcome(id).await?;
    let work_items = repo.list_work_items_for_outcome(id, None, None).await?;

    let source_key = sha256_hex(
        format!(
            "{}|{}|{}|{}|{}",
            outcome.id,
            outcome.revision,
            outcome.current_contract_revision,
            work_items.len(),
            outputs.len()
        )
        .as_bytes(),
    );

    if let Some(ref cached) = outcome.brief_cache
        && cached.get("sourceKey").and_then(Value::as_str) == Some(source_key.as_str())
    {
        return Ok((StatusCode::OK, Json(cached.clone())).into_response());
    }

    let completed_count = work_items
        .iter()
        .filter(|w| matches!(w.status.as_str(), "completed" | "accepted"))
        .count();
    let brief = json!({
        "outcomeId": outcome.id,
        "sourceKey": source_key,
        "title": outcome.title,
        "status": outcome.status,
        "contractRevision": outcome.current_contract_revision,
        "headline": outcome.summary.clone().unwrap_or_else(|| outcome.title.clone()),
        "workItemSummary": {
            "total": work_items.len(),
            "completed": completed_count,
        },
        "outputCount": outputs.len(),
        "generatedAt": Utc::now().to_rfc3339(),
        "readOnly": true,
    });

    // Update display cache only (zero business state mutation)
    let _ = sqlx::query("UPDATE outcomes SET brief_cache = $2 WHERE id = $1")
        .bind(id)
        .bind(&brief)
        .execute(&state.pool)
        .await;

    Ok((StatusCode::OK, Json(brief)).into_response())
}

/// `GET /api/v0/outcomes/:id/revisions/:n/results-summary` — read-only results summary & charts.
pub async fn get_revision_results_summary_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, rev_num)): Path<(Uuid, i32)>,
) -> ApiResult<Response> {
    let outcome = require_outcome_owner(&state, &auth, id).await?;
    let repo = OutcomeRepo::new(state.pool.clone());
    let rev = repo
        .get_contract_revision_by_number(id, rev_num)
        .await?
        .ok_or_else(|| ApiError::from(OutcomeErrors::contract_revision_not_found()))?;

    let criteria = repo.list_criteria_for_revision(rev.id).await?;
    let evidence = repo.list_evidence_for_revision(rev.id).await?;
    let outputs = repo.list_outputs_for_outcome(id).await?;
    let reviews = repo.list_reviews_for_revision(rev.id).await?;

    let summary = json!({
        "outcomeId": outcome.id,
        "contractRevision": rev.revision,
        "contractRevisionId": rev.id,
        "goalStatement": rev.goal_statement,
        "criteriaCount": criteria.len(),
        "evidenceCount": evidence.len(),
        "reviewCount": reviews.len(),
        "outputs": outputs,
        "charts": [],
        "generatedAt": Utc::now().to_rfc3339(),
        "readOnly": true,
    });

    Ok((StatusCode::OK, Json(summary)).into_response())
}

/// `GET /api/v0/outcomes/work-threads/:botId`
pub async fn list_work_threads_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
    Query(q): Query<WorkThreadsQuery>,
) -> ApiResult<Response> {
    let repo = OutcomeRepo::new(state.pool.clone());
    let items = repo
        .list_work_threads_for_bot(
            &auth.user_id,
            bot_id,
            q.archived.unwrap_or(false),
            q.limit.unwrap_or(50),
        )
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "botId": bot_id,
            "archived": q.archived.unwrap_or(false),
            "items": items,
        })),
    )
        .into_response())
}

/// `POST /api/v0/outcomes/:id/work-items/:wid/stop`
pub async fn stop_work_item_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, wid)): Path<(Uuid, Uuid)>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    let mut tx = state.pool.begin().await?;
    OutcomeRepo::lock_outcome_in_tx(&mut tx, id).await?;
    OutcomeRepo::lock_work_items_in_tx(&mut tx, &[wid]).await?;

    let wi = OutcomeRepo::get_work_item_in_tx(&mut tx, wid)
        .await?
        .filter(|w| w.outcome_id == id)
        .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;

    let updated_wi = OutcomeRepo::update_work_item_status_in_tx(
        &mut tx,
        wid,
        "cancelled",
        Some("stopped_by_owner"),
        false,
        true,
    )
    .await?;

    // Cancel any active runs associated with this work item
    sqlx::query(
        r#"
        UPDATE runs
        SET status = 'cancelled',
            completed_at = COALESCE(completed_at, now()),
            updated_at = now()
        WHERE outcome_work_item_id = $1
          AND status IN ('queued', 'running')
        "#,
    )
    .bind(wid)
    .execute(&mut *tx)
    .await?;

    let _ =
        OutcomeRepo::recompute_standard_outcome_status_in_tx(&mut tx, id, &auth.user_id).await?;
    OutcomeRepo::emit_outcome_event_in_tx(
        &mut tx,
        &OutcomeEventMeta {
            internal_topic: event_topics::OUTCOME_WORK_ITEM_UPDATED,
            outcome_id: id,
            contract_revision: None,
            work_item_id: Some(wid),
            run_id: None,
            actor_id: &auth.user_id,
            correlation_id: None,
            idempotency_key: None,
            payload: json!({
                "previousStatus": wi.status,
                "status": "cancelled",
                "reason": "stopped_by_owner",
            }),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();

    Ok((
        StatusCode::OK,
        Json(json!({
            "stopped": true,
            "workItem": updated_wi,
        })),
    )
        .into_response())
}

/// `GET /api/v0/outcomes/:id/work-items/:wid/transcript`
pub async fn get_work_item_transcript_handler(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((id, wid)): Path<(Uuid, Uuid)>,
    Query(q): Query<TranscriptQuery>,
) -> ApiResult<Response> {
    let _ = require_outcome_owner(&state, &auth, id).await?;
    if let Some(lim) = q.limit
        && lim <= 0
    {
        return Err(ApiError::from(OutcomeErrors::invalid_request(
            "limit must be a positive integer",
        )));
    }
    let repo = OutcomeRepo::new(state.pool.clone());
    let wi = repo
        .get_work_item(wid)
        .await?
        .filter(|w| w.outcome_id == id)
        .ok_or_else(|| ApiError::from(OutcomeErrors::work_item_not_found()))?;

    let items = repo
        .list_work_item_transcript(wi.id, q.before, q.limit.unwrap_or(50))
        .await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "outcomeId": id,
            "workItemId": wid,
            "items": items,
        })),
    )
        .into_response())
}
