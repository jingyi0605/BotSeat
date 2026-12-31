//! Internal Hub two-phase enterprise Bot handover routes (`FP-080`, all 10 `/api/internal/handover/*` endpoints).
//!
//! Protected by `BOTSEAT_CONTROL_TOKEN` via `auth_middleware`.
//! Enforces:
//! - Personal bots strictly rejected (`403 personal_bot_enterprise_action_forbidden`)
//! - Zero dual-control window (`freeze` cancels runs/subagents/leases/routines/webhooks/bindings/approvals/voice/VNC)
//! - Fail-Closed privacy separation scan (`409 privacy_separation_uncertain`)
//! - Invisible staging import (`provisioning` + `handover_pending`, blank `bot_dm`, `seq=1` memory snapshot)
//! - Hub committed `authorityReceipt` required for activation
//! - Source cleanup writes irreversible `31 retired_agents` tombstone & detaches original group memberships.

use axum::Json;
use axum::extract::{Extension, State};
use botseat_core::enterprise::{HandoverAuthorityReceipt, validate_sanitized_bot_handover_bundle};
use botseat_db::{HubAuthoritativeBotRecord, Spec011HandoverRepo};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

fn require_enterprise_id(state: &AppState) -> ApiResult<String> {
    if !state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "personal_bot_enterprise_action_forbidden",
            "Enterprise handover operations are forbidden in personal spaces",
        ));
    }
    Ok(state
        .config
        .space_env
        .enterprise_id
        .clone()
        .unwrap_or_else(|| "enterprise".to_owned()))
}

/// `GET /api/enterprise/handover/incoming` (employee endpoint, Spec 011.1)
///
/// Read-only handover progress for the *receiving* employee: only rows whose target owner is the
/// caller are returned, never the bundle digest nor any predecessor private data.
pub async fn get_incoming_handovers(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    if !state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_collab_disabled",
            "Enterprise handover status is only available in enterprise spaces",
        ));
    }
    let ent_id = require_enterprise_id(&state)?;
    let repo = Spec011HandoverRepo::new(state.pool.clone());
    let items = repo
        .list_incoming_for_user(&ent_id, &auth.user_id, 50)
        .await?;
    Ok(Json(json!({ "handovers": items })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeRequest {
    pub bot_id: Uuid,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /api/internal/handover/freeze`
pub async fn post_freeze(
    State(state): State<AppState>,
    Json(req): Json<FreezeRequest>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_id(&state)?;
    let repo = Spec011HandoverRepo::new(state.pool.clone());
    let report = repo.freeze_bot(req.bot_id, req.reason.as_deref()).await?;

    // Immediately revoke any active VNC screen control sessions for this bot
    let revoked_vnc = state.vnc_proxy.revoke_bot(&req.bot_id.to_string());
    state.wakeup.notify();

    Ok(Json(json!({
        "freeze": report,
        "revokedVncSessions": revoked_vnc,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnfreezeRequest {
    pub bot_id: Uuid,
}

/// `POST /api/internal/handover/unfreeze`
pub async fn post_unfreeze(
    State(state): State<AppState>,
    Json(req): Json<UnfreezeRequest>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_id(&state)?;
    let repo = Spec011HandoverRepo::new(state.pool.clone());
    let bot = repo.unfreeze_bot(req.bot_id).await?;
    state.wakeup.notify();
    Ok(Json(json!({
        "botId": bot.id,
        "enterpriseLifecycle": bot.enterprise_lifecycle.as_str(),
        "ownershipEpoch": bot.ownership_epoch,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRequest {
    pub handover_id: String,
    pub bot_id: Uuid,
    pub target_owner_user_id: String,
    pub expected_source_epoch: i32,
    pub target_epoch: i32,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub trigger_type: Option<String>,
}

/// `POST /api/internal/handover/export`
pub async fn post_export(
    State(state): State<AppState>,
    Json(req): Json<ExportRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_id(&state)?;
    let repo = Spec011HandoverRepo::new(state.pool.clone());
    let idem = req
        .idempotency_key
        .unwrap_or_else(|| format!("export:{}", req.handover_id));
    let trigger = req.trigger_type.as_deref().unwrap_or("offboarding");

    let bundle = repo
        .export_bot_bundle(
            &req.handover_id,
            &idem,
            req.bot_id,
            &ent_id,
            &req.target_owner_user_id,
            req.expected_source_epoch,
            req.target_epoch,
            trigger,
        )
        .await?;

    Ok(Json(json!({
        "handoverId": req.handover_id,
        "handoverFormat": "bundle-v1",
        "bundle": bundle,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackExportRequest {
    pub handover_id: String,
    pub bot_id: Uuid,
}

/// `POST /api/internal/handover/rollback-export`
pub async fn post_rollback_export(
    State(state): State<AppState>,
    Json(req): Json<RollbackExportRequest>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_id(&state)?;
    let repo = Spec011HandoverRepo::new(state.pool.clone());
    let bot = repo.rollback_export(&req.handover_id, req.bot_id).await?;
    Ok(Json(json!({
        "handoverId": req.handover_id,
        "botId": bot.id,
        "enterpriseLifecycle": bot.enterprise_lifecycle.as_str(),
        "ownershipEpoch": bot.ownership_epoch,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageImportRequest {
    pub bundle: Value,
    #[serde(default)]
    pub expected_target_owner_user_id: Option<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub trigger_type: Option<String>,
}

/// `POST /api/internal/handover/stage-import`
pub async fn post_stage_import(
    State(state): State<AppState>,
    Json(req): Json<StageImportRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_id(&state)?;
    // Strictly require an externally authoritative expected owner (explicit request param or
    // configured enterprise_owner_user_id); NEVER self-authenticate from the untrusted bundle!
    let expected_owner = req
        .expected_target_owner_user_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(state.config.enterprise_owner_user_id.as_deref())
        .ok_or_else(|| {
            ApiError::bad_request(
                "handover_assignee_invalid",
                "Explicit expectedTargetOwnerUserId or configured BOTSEAT_ENTERPRISE_OWNER_USER_ID is required for stage-import",
            )
        })?;

    let validated = validate_sanitized_bot_handover_bundle(&req.bundle, &ent_id, expected_owner)?;
    let idem = req
        .idempotency_key
        .unwrap_or_else(|| format!("stage-import:{}", validated.handover_id));
    let trigger = req.trigger_type.as_deref().unwrap_or("offboarding");

    let repo = Spec011HandoverRepo::new(state.pool.clone());
    let report = repo.stage_import(&validated, &idem, trigger).await?;

    Ok(Json(
        serde_json::to_value(report).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupStagedRequest {
    pub handover_id: String,
    pub bot_id: Uuid,
}

/// `POST /api/internal/handover/cleanup-staged`
pub async fn post_cleanup_staged(
    State(state): State<AppState>,
    Json(req): Json<CleanupStagedRequest>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_id(&state)?;
    let repo = Spec011HandoverRepo::new(state.pool.clone());
    let cleaned = repo.cleanup_staged(&req.handover_id, req.bot_id).await?;
    Ok(Json(json!({
        "handoverId": req.handover_id,
        "botId": req.bot_id,
        "cleaned": cleaned,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivateRequest {
    pub authority_receipt: HandoverAuthorityReceipt,
}

/// `POST /api/internal/handover/activate`
pub async fn post_activate(
    State(state): State<AppState>,
    Json(req): Json<ActivateRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_id(&state)?;
    if req.authority_receipt.enterprise_id != ent_id {
        return Err(ApiError::forbidden(
            "hub_enterprise_mismatch",
            "Authority receipt enterpriseId does not match this instance",
        ));
    }
    let repo = Spec011HandoverRepo::new(state.pool.clone());
    let bot = repo.activate_staged(&req.authority_receipt).await?;
    if bot.is_primary {
        crate::enterprise::project_routes::report_primary_bot_to_hub(&state, &bot).await;
    }
    state.wakeup.notify();

    Ok(Json(json!({
        "handoverId": req.authority_receipt.handover_id,
        "botId": bot.id,
        "ownerUserId": bot.owner_user_id,
        "ownershipEpoch": bot.ownership_epoch,
        "lifecycleStatus": bot.enterprise_lifecycle.as_str(),
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileTimeoutRequest {
    pub handover_id: String,
    pub bot_id: Uuid,
}

/// `POST /api/internal/handover/reconcile-timeout`
/// Queries Hub `GET /api/v1/internal/handovers/:id/authority` to decide activate vs cleanup.
pub async fn post_reconcile_timeout(
    State(state): State<AppState>,
    Json(req): Json<ReconcileTimeoutRequest>,
) -> ApiResult<Json<Value>> {
    let _ent = require_enterprise_id(&state)?;
    let receipt = state
        .enterprise
        .hub_client
        .fetch_handover_authority(&state.config, &req.handover_id)
        .await?;
    let repo = Spec011HandoverRepo::new(state.pool.clone());

    match receipt.status.as_str() {
        "committed" => {
            let bot = repo.activate_staged(&receipt).await?;
            if bot.is_primary {
                crate::enterprise::project_routes::report_primary_bot_to_hub(&state, &bot).await;
            }
            state.wakeup.notify();
            Ok(Json(json!({
                "action": "activated",
                "handoverId": req.handover_id,
                "botId": bot.id,
                "ownershipEpoch": bot.ownership_epoch,
                "lifecycleStatus": bot.enterprise_lifecycle.as_str(),
            })))
        }
        "cancelled" | "failed" | "rolled_back" => {
            let cleaned = repo.cleanup_staged(&req.handover_id, req.bot_id).await?;
            Ok(Json(json!({
                "action": "cleaned_staged",
                "handoverId": req.handover_id,
                "botId": req.bot_id,
                "cleaned": cleaned,
            })))
        }
        other => Ok(Json(json!({
            "action": "pending",
            "handoverId": req.handover_id,
            "hubStatus": other,
        }))),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FinalizeSourceCleanupRequest {
    #[serde(default)]
    pub handover_id: Option<String>,
    pub bot_id: Uuid,
    pub target_epoch: i32,
    #[serde(default)]
    pub pending_cleanup: Option<Value>,
}

/// `POST /api/internal/handover/finalize-source-cleanup`
pub async fn post_finalize_source_cleanup(
    State(state): State<AppState>,
    Json(req): Json<FinalizeSourceCleanupRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_id(&state)?;
    let repo = Spec011HandoverRepo::new(state.pool.clone());

    // Revoke VNC and terminate any background shells on computer (if configured)
    let _ = state.vnc_proxy.revoke_bot(&req.bot_id.to_string());
    let mut pending = req
        .pending_cleanup
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();

    if let Some(comp_url) = state.config.computer_base_url.as_deref()
        && let Err(_err) = state
            .computer
            .stop_background_shells(comp_url, req.bot_id, &[])
            .await
    {
        pending.push(json!("stop_background_shells"));
    }

    let report = repo
        .finalize_source_cleanup(
            req.handover_id.as_deref(),
            req.bot_id,
            &ent_id,
            req.target_epoch,
            Value::Array(pending),
        )
        .await?;
    state.wakeup.notify();

    Ok(Json(
        serde_json::to_value(report).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileOwnershipRequest {
    #[serde(default)]
    pub authoritative_bots: Option<Vec<HubAuthoritativeBotRecord>>,
}

/// `POST /api/internal/handover/reconcile-ownership`
pub async fn post_reconcile_ownership(
    State(state): State<AppState>,
    Json(req): Json<ReconcileOwnershipRequest>,
) -> ApiResult<Json<Value>> {
    let ent_id = require_enterprise_id(&state)?;
    let repo = Spec011HandoverRepo::new(state.pool.clone());
    let authoritative = match req.authoritative_bots {
        Some(list) => list,
        None => {
            let local = repo.list_enterprise_bots_for_reconcile().await?;
            state
                .enterprise
                .hub_client
                .fetch_authoritative_ownership(&state.config, &local)
                .await?
        }
    };

    let report = repo
        .reconcile_ownership(
            &ent_id,
            state.config.enterprise_owner_user_id.as_deref(),
            &authoritative,
        )
        .await?;
    for bot_id in report
        .frozen_bots
        .iter()
        .chain(report.transferred_bots.iter())
    {
        let _ = state.vnc_proxy.revoke_bot(&bot_id.to_string());
    }
    state.wakeup.notify();

    Ok(Json(
        serde_json::to_value(report).unwrap_or_else(|_| json!({})),
    ))
}
