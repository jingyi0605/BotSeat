//! Workspace model policy, personal 4-dim conserved token usage details (`FP-066`),
//! enterprise 8-field read-only token usage whitelist, and `paused_needs_verification`
//! single-owner/ownership-epoch decision endpoint (`Spec 008` Requirement 7 & 8).

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use botseat_core::OwnershipGuard;
use botseat_core::enums::EnterpriseLifecycle;
use botseat_core::model_governance::{
    UsagePeriod, WorkspaceModelGuard, validate_tz_offset_minutes,
};
use botseat_db::ModelUsageRepo;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::model_gateway::resolve_internal_enterprise_member_id;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct ModelPolicyQuery {
    pub refresh: Option<String>,
}

/// `GET /api/v0/workspace/model-policy?refresh=1`
pub async fn get_workspace_model_policy(
    State(state): State<AppState>,
    Query(q): Query<ModelPolicyQuery>,
) -> Json<Value> {
    let force_refresh = q
        .refresh
        .as_deref()
        .is_some_and(|v| matches!(v, "1" | "true" | "TRUE"));
    let policy = state
        .model_gateway
        .hub_client
        .get_workspace_policy(&state.config, force_refresh)
        .await;
    Json(serde_json::to_value(&policy).unwrap_or_else(|_| json!({})))
}

#[derive(Debug, Deserialize)]
pub struct TokenUsageSummaryQuery {
    pub window: Option<String>,
}

/// `GET /api/v0/workspace/token-usage?window=<label>`
pub async fn get_workspace_token_usage(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<TokenUsageSummaryQuery>,
) -> ApiResult<Response> {
    build_token_usage_summary_response(&state, &auth.user_id, q.window.as_deref()).await
}

/// `GET /api/internal/workspace/token-usage?window=<label>&memberId=<id>` (CLI internal token)
pub async fn get_internal_workspace_token_usage(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<InternalTokenUsageQuery>,
) -> ApiResult<Response> {
    let member = if state.config.is_enterprise() {
        resolve_internal_enterprise_member_id(&state, &headers, None, q.member_id.as_deref())
            .await?
    } else {
        q.member_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("local-owner")
            .to_owned()
    };
    build_token_usage_summary_response(&state, &member, q.window.as_deref()).await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalTokenUsageQuery {
    pub window: Option<String>,
    pub member_id: Option<String>,
}

async fn build_token_usage_summary_response(
    state: &AppState,
    member_id: &str,
    window: Option<&str>,
) -> ApiResult<Response> {
    let window_label = window
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("30d");

    let payload = if state.config.is_enterprise() {
        let view = state
            .model_gateway
            .hub_client
            .fetch_employee_token_usage(&state.config, member_id, window_label)
            .await;
        serde_json::to_value(&view).unwrap_or_else(|_| json!({}))
    } else {
        let repo = ModelUsageRepo::new(state.pool.clone());
        let space_id = state.config.effective_space_id();
        let summary = repo
            .query_personal_usage_summary(&space_id, window_label, Utc::now())
            .await?;
        serde_json::to_value(&summary).unwrap_or_else(|_| json!({}))
    };

    let mut resp = Json(payload).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

/// `GET /api/v0/workspace/token-usage/projects?window=<label>`
///
/// Enterprise space only (`Hub Spec 014` Req 10.3): returns the caller's own read-only
/// per-project token usage breakdown from Hub `GET /api/v1/me/token-usage/projects`.
pub async fn get_workspace_token_usage_projects(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<TokenUsageSummaryQuery>,
) -> ApiResult<Response> {
    if !state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_collab_disabled",
            "Per-project enterprise token usage is only available in enterprise spaces",
        ));
    }
    let window_label = q
        .window
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("current_month");
    let view = state
        .model_gateway
        .hub_client
        .fetch_employee_project_token_usage(&state.config, &auth.user_id, window_label)
        .await;
    let payload = serde_json::to_value(&view).unwrap_or_else(|_| json!({}));
    let mut resp = Json(payload).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsageDetailsQuery {
    pub period: Option<String>,
    pub tz_offset_minutes: Option<i32>,
}

/// `GET /api/v0/workspace/token-usage/details?period=...&tzOffsetMinutes=...`
///
/// Personal space only; enterprise space MUST return `403 enterprise_model_managed_by_hub`.
pub async fn get_workspace_token_usage_details(
    State(state): State<AppState>,
    Query(q): Query<TokenUsageDetailsQuery>,
) -> ApiResult<Response> {
    WorkspaceModelGuard::require_personal_surface(
        state.config.space_env.space_type,
        "personal_token_usage_details",
    )?;

    let period = UsagePeriod::parse(q.period.as_deref())?;
    let tz_offset = validate_tz_offset_minutes(q.tz_offset_minutes.unwrap_or(0))?;

    let repo = ModelUsageRepo::new(state.pool.clone());
    let space_id = state.config.effective_space_id();
    let details = repo
        .query_personal_usage_details(&space_id, period, tz_offset, Utc::now())
        .await?;

    let mut resp =
        Json(serde_json::to_value(&details).unwrap_or_else(|_| json!({}))).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunVerificationRequest {
    pub decision: String,
    pub ownership_epoch: Option<i32>,
}

/// `POST /api/v0/runs/:id/verification` (and alias `/verification-decision`)
///
/// Only the exclusive current owner at the bot's active `ownership_epoch` may decide on a
/// `paused_needs_verification` (`external_side_effect_state = 'pending_verify'`) run.
pub async fn post_run_verification(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(run_id): Path<Uuid>,
    Json(req): Json<RunVerificationRequest>,
) -> ApiResult<Json<Value>> {
    let decision = req.decision.trim();
    if !matches!(
        decision,
        "verified_continue" | "no_effect_retry" | "terminate"
    ) {
        return Err(ApiError::bad_request(
            "invalid_verification_decision",
            "Decision must be 'verified_continue', 'no_effect_retry', or 'terminate'",
        ));
    }

    let mut tx = state.pool.begin().await?;

    let row = sqlx::query(
        r#"
        SELECT r.id, r.bot_id, r.external_side_effect_state, r.ownership_epoch AS run_epoch,
               b.owner_user_id, b.ownership_epoch AS bot_epoch, b.enterprise_lifecycle
        FROM runs r
        INNER JOIN bots b ON b.id = r.bot_id
        WHERE r.id = $1
        FOR UPDATE OF r
        "#,
    )
    .bind(run_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::not_found("run_not_found", "Run not found"))?;

    let bot_id: Uuid = row.try_get("bot_id")?;
    let side_effect_state: String = row.try_get("external_side_effect_state")?;
    let bot_owner: String = row.try_get("owner_user_id")?;
    let bot_epoch: i32 = row.try_get("bot_epoch")?;
    let lifecycle_str: String = row.try_get("enterprise_lifecycle")?;
    let lifecycle: EnterpriseLifecycle = lifecycle_str.parse()?;

    let actor_epoch = req
        .ownership_epoch
        .or(auth.actor_ownership_epoch)
        .unwrap_or(bot_epoch);

    OwnershipGuard::check_bot_owner(&auth.user_id, &bot_owner, actor_epoch, bot_epoch, lifecycle)?;

    if side_effect_state != "pending_verify" {
        return Err(ApiError::conflict(
            "run_not_awaiting_verification",
            "Run is not awaiting external side-effect verification",
        ));
    }

    // Resume decisions (`verified_continue`, `no_effect_retry`) transition the run to `queued`
    // and enqueue a durable `bot-wake` job in the same transaction so the worker cleanly resumes
    // execution instead of leaving a dangling `running` row.
    let (next_effect_state, next_run_status, enqueue_wake) = match decision {
        "verified_continue" => ("confirmed", "queued", true),
        "no_effect_retry" => ("none", "queued", true),
        "terminate" => ("confirmed", "cancelled", false),
        _ => unreachable!(),
    };

    let updated = sqlx::query(
        r#"
        UPDATE runs
        SET external_side_effect_state = $2,
            status = $3,
            pause_reason_code = NULL,
            completed_at = CASE WHEN $3 = 'cancelled' THEN now() ELSE completed_at END,
            updated_at = now()
        WHERE id = $1
          AND external_side_effect_state = 'pending_verify'
        "#,
    )
    .bind(run_id)
    .bind(next_effect_state)
    .bind(next_run_status)
    .execute(&mut *tx)
    .await?;

    if updated.rows_affected() != 1 {
        return Err(ApiError::conflict(
            "run_not_awaiting_verification",
            "Run verification was already processed concurrently",
        ));
    }

    sqlx::query(
        r#"
        UPDATE run_side_effects
        SET state = $2,
            verification_decision = $3,
            verified_by_user_id = $4,
            updated_at = now()
        WHERE run_id = $1 AND state = 'pending_verify'
        "#,
    )
    .bind(run_id)
    .bind(next_effect_state)
    .bind(decision)
    .bind(&auth.user_id)
    .execute(&mut *tx)
    .await?;

    let mut resumed_job_id: Option<Uuid> = None;
    if enqueue_wake {
        let wake_job_id = botseat_core::ids::new_uuid_v7();
        sqlx::query(
            r#"
            INSERT INTO job_queue (
                id, queue_name, status, payload, priority, run_at, attempts, max_attempts,
                dedupe_key, created_at, updated_at
            )
            VALUES ($1, 'bot-wake', 'queued', $2, 10, now(), 0, 5, $3, now(), now())
            ON CONFLICT (queue_name, dedupe_key)
            WHERE dedupe_key IS NOT NULL AND status IN ('queued', 'running')
            DO NOTHING
            "#,
        )
        .bind(wake_job_id)
        .bind(json!({
            "reason": "verification_resumed",
            "decision": decision,
            "runId": run_id,
            "botId": bot_id,
            "ownershipEpoch": bot_epoch,
            "verifiedBy": auth.user_id,
        }))
        .bind(format!("verify-resume:{run_id}"))
        .execute(&mut *tx)
        .await?;
        resumed_job_id = Some(wake_job_id);
    }

    tx.commit().await?;
    state.wakeup.notify();

    Ok(Json(json!({
        "runId": run_id,
        "decision": decision,
        "externalSideEffectState": next_effect_state,
        "status": next_run_status,
        "resumedJobId": resumed_job_id,
        "verifiedBy": auth.user_id,
    })))
}
