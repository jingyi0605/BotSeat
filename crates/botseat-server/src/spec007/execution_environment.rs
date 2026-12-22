//! Multi-computer execution environment CRUD (personal), internal Hub governance
//! (`sync`, `drain-switch`, `freeze-reclaim`, `freeze-employee`, `callback-verify`),
//! and controlled host machine grants (`FP-056`).

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use botseat_core::enums::{ComputerLifecycleState, ComputerRole, EnterpriseLifecycle};
use botseat_core::execution_env::validate_computer_lifecycle_transition;
use botseat_core::models::{Computer, HostMachineGrant};
use botseat_core::new_uuid_v7;
use botseat_db::{
    ComputersRepo, HostMachineGrantsRepo, RuntimeRepo, decrypt_secret, encrypt_secret,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// External API view of a computer (NEVER leaks `baseUrl` in enterprise mode or `controlToken` anywhere).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicComputerView {
    pub id: Uuid,
    pub name: String,
    pub role: ComputerRole,
    pub lifecycle_state: ComputerLifecycleState,
    pub isolation_rank: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub control_epoch: i64,
    pub capabilities: Value,
    pub browser_profile_mode: String,
    pub image_ref: Option<String>,
    pub last_heartbeat_at: Option<DateTime<Utc>>,
}

impl PublicComputerView {
    fn from_model(c: Computer, is_enterprise: bool) -> Self {
        Self {
            id: c.id,
            name: c.name,
            role: c.role,
            lifecycle_state: c.lifecycle_state,
            isolation_rank: c.isolation_rank,
            // Enterprise frontend MUST NEVER see internal endpointUrl or controlToken!
            base_url: if is_enterprise {
                None
            } else {
                Some(c.base_url)
            },
            control_epoch: c.control_epoch,
            capabilities: c.capabilities,
            browser_profile_mode: c.browser_profile_mode,
            image_ref: c.image_ref,
            last_heartbeat_at: c.last_heartbeat_at,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateComputerRequest {
    pub name: String,
    #[serde(default = "default_role")]
    pub role: ComputerRole,
    pub base_url: String,
    #[serde(default)]
    pub control_token: Option<String>,
    #[serde(default)]
    pub isolation_rank: i32,
    #[serde(default)]
    pub browser_profile_mode: Option<String>,
    #[serde(default)]
    pub capabilities: Option<Value>,
    #[serde(default)]
    pub image_ref: Option<String>,
}

fn default_role() -> ComputerRole {
    ComputerRole::Default
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchComputerRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub role: Option<ComputerRole>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub control_token: Option<String>,
    #[serde(default)]
    pub isolation_rank: Option<i32>,
    #[serde(default)]
    pub browser_profile_mode: Option<String>,
    #[serde(default)]
    pub capabilities: Option<Value>,
    #[serde(default)]
    pub image_ref: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteComputerQuery {
    #[serde(default)]
    pub reassign_to_default: bool,
}

/// `GET /api/execution-environments`
pub async fn list_execution_environments(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let is_ent = state.config.is_enterprise();
    let list = repo
        .list_for_owner(&auth.user_id, auth.enterprise_id.as_deref())
        .await?;
    let views: Vec<PublicComputerView> = list
        .into_iter()
        .map(|c| PublicComputerView::from_model(c, is_ent))
        .collect();
    Ok(Json(json!({ "environments": views })))
}

/// `POST /api/execution-environments` (Personal mode only; 403 in enterprise space!)
pub async fn create_execution_environment(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateComputerRequest>,
) -> ApiResult<Json<PublicComputerView>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_computer_crud_forbidden",
            "Personal computer CRUD is disabled in enterprise spaces; computers are managed by Hub",
        ));
    }
    if req.name.trim().is_empty() || req.base_url.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "name and baseUrl must not be empty",
        ));
    }

    let browser_mode = if req.role == ComputerRole::Dedicated {
        "isolated".to_owned()
    } else {
        req.browser_profile_mode
            .unwrap_or_else(|| "shared".to_owned())
    };
    let enc_tok = match req.control_token.as_deref().filter(|s| !s.is_empty()) {
        Some(plain) => Some(encrypt_secret(&state.config.auth_secret, plain.as_bytes())?),
        None => None,
    };
    let now = Utc::now();
    let computer = Computer {
        id: new_uuid_v7(),
        owner_user_id: auth.user_id,
        enterprise_id: None,
        name: req.name.trim().to_owned(),
        role: req.role,
        lifecycle_state: ComputerLifecycleState::Ready,
        isolation_rank: req.isolation_rank.max(0),
        base_url: req.base_url.trim().to_owned(),
        control_token_enc: enc_tok,
        control_epoch: 1,
        capabilities: req.capabilities.unwrap_or_else(|| json!({})),
        browser_profile_mode: browser_mode,
        image_ref: req.image_ref,
        last_heartbeat_at: Some(now),
        created_at: now,
        updated_at: now,
    };
    let repo = ComputersRepo::new(state.pool.clone());
    repo.insert(&computer).await?;
    Ok(Json(PublicComputerView::from_model(computer, false)))
}

/// `PATCH /api/execution-environments/{id}` (Personal only; 403 in enterprise)
pub async fn patch_execution_environment(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<PatchComputerRequest>,
) -> ApiResult<Json<PublicComputerView>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_computer_crud_forbidden",
            "Personal computer modification is disabled in enterprise spaces",
        ));
    }
    let repo = ComputersRepo::new(state.pool.clone());
    let existing = repo
        .get_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;
    if existing.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "forbidden",
            "Not owner of this computer",
        ));
    }

    let enc_tok = match req.control_token {
        Some(plain) if !plain.is_empty() => Some(Some(encrypt_secret(
            &state.config.auth_secret,
            plain.as_bytes(),
        )?)),
        Some(_) => Some(None),
        None => None,
    };

    let updated = repo
        .update_computer(
            id,
            req.name.as_deref(),
            req.role,
            req.base_url.as_deref(),
            enc_tok,
            req.isolation_rank,
            req.browser_profile_mode.as_deref(),
            req.capabilities.as_ref(),
            req.image_ref.as_ref().map(|s| Some(s.as_str())),
        )
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;

    Ok(Json(PublicComputerView::from_model(updated, false)))
}

/// `DELETE /api/execution-environments/{id}` (Personal only; supports `?reassignToDefault=true`)
pub async fn delete_execution_environment(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Query(q): Query<DeleteComputerQuery>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        return Err(ApiError::forbidden(
            "enterprise_computer_crud_forbidden",
            "Personal computer deletion is disabled in enterprise spaces",
        ));
    }
    let repo = ComputersRepo::new(state.pool.clone());
    let existing = repo
        .get_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;
    if existing.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "forbidden",
            "Not owner of this computer",
        ));
    }

    let reassign_target = if q.reassign_to_default {
        repo.list_for_owner(&auth.user_id, None)
            .await?
            .into_iter()
            .find(|c| c.id != id && c.role == ComputerRole::Default)
            .map(|c| c.id)
    } else {
        None
    };

    let deleted = repo.delete_and_maybe_reassign(id, reassign_target).await?;
    Ok(Json(json!({
        "deleted": deleted,
        "reassignedTo": reassign_target,
    })))
}

/// `POST /api/execution-environments/{id}/test`
pub async fn test_execution_environment(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let comp = repo
        .get_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;
    if comp.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "forbidden",
            "Not owner of this computer",
        ));
    }
    let healthy = state.computer.probe_health(&comp.base_url).await;
    let updated = repo.record_heartbeat(id, Utc::now(), healthy).await?;
    Ok(Json(json!({
        "computerId": id,
        "healthy": healthy,
        "lifecycleState": updated.map(|u| u.lifecycle_state.as_str()),
    })))
}

/// `GET /api/execution-environments/telemetry`
pub async fn get_execution_environments_telemetry(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let comps = repo
        .list_for_owner(&auth.user_id, auth.enterprise_id.as_deref())
        .await?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut items = Vec::with_capacity(comps.len());
    for c in comps {
        let tok = resolve_computer_token(&state, &c);
        let url = format!("{}/v1/system/telemetry", c.base_url.trim_end_matches('/'));
        let mut req = client.get(&url);
        if let Some(t) = tok {
            req = req.bearer_auth(t);
        }
        let telemetry = match req.send().await {
            Ok(resp) if resp.status().is_success() => resp.json::<Value>().await.ok(),
            _ => None,
        };
        items.push(json!({
            "computerId": c.id,
            "name": c.name,
            "lifecycleState": c.lifecycle_state.as_str(),
            "telemetry": telemetry,
        }));
    }
    Ok(Json(json!({ "items": items })))
}

// --- Internal Hub Governance Endpoints (`/api/internal/execution-environments/*`) ---

/// `GET /api/internal/execution-environments`
pub async fn internal_list_execution_environments(
    State(state): State<AppState>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let list = repo.list_all().await?;
    Ok(Json(json!({ "environments": list })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubAllocationItem {
    pub id: Uuid,
    pub owner_user_id: String,
    pub enterprise_id: String,
    pub name: String,
    pub role: ComputerRole,
    pub lifecycle_state: ComputerLifecycleState,
    pub isolation_rank: i32,
    pub base_url: String,
    #[serde(default)]
    pub control_token: Option<String>,
    #[serde(default = "default_epoch")]
    pub control_epoch: i64,
    #[serde(default)]
    pub capabilities: Value,
    #[serde(default)]
    pub browser_profile_mode: Option<String>,
    #[serde(default)]
    pub image_ref: Option<String>,
    pub allocation_revision: i64,
}

fn default_epoch() -> i64 {
    1
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubSyncRequest {
    pub allocations: Vec<HubAllocationItem>,
}

/// `POST /api/internal/execution-environments/sync` (enforces monotonic `allocationRevision`).
pub async fn internal_sync_execution_environments(
    State(state): State<AppState>,
    Json(req): Json<HubSyncRequest>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let mut applied = Vec::new();
    let mut skipped_stale = Vec::new();

    for item in req.allocations {
        let mut caps = if item.capabilities.is_object() {
            item.capabilities
        } else {
            json!({})
        };
        if let Some(obj) = caps.as_object_mut() {
            obj.insert(
                "allocationRevision".to_owned(),
                json!(item.allocation_revision),
            );
        }
        let enc_tok = match item.control_token.as_deref().filter(|s| !s.is_empty()) {
            Some(plain) => Some(encrypt_secret(&state.config.auth_secret, plain.as_bytes())?),
            None => None,
        };
        let bpm = if item.role == ComputerRole::Dedicated {
            "isolated".to_owned()
        } else {
            item.browser_profile_mode
                .unwrap_or_else(|| "shared".to_owned())
        };
        let now = Utc::now();
        let comp = Computer {
            id: item.id,
            owner_user_id: item.owner_user_id,
            enterprise_id: Some(item.enterprise_id),
            name: item.name,
            role: item.role,
            lifecycle_state: item.lifecycle_state,
            isolation_rank: item.isolation_rank,
            base_url: item.base_url,
            control_token_enc: enc_tok,
            control_epoch: item.control_epoch.max(1),
            capabilities: caps,
            browser_profile_mode: bpm,
            image_ref: item.image_ref,
            last_heartbeat_at: None,
            created_at: now,
            updated_at: now,
        };
        if repo
            .upsert_enterprise_allocation(&comp, item.allocation_revision)
            .await?
        {
            applied.push(item.id);
        } else {
            skipped_stale.push(item.id);
        }
    }

    Ok(Json(json!({
        "applied": applied,
        "skippedStale": skipped_stale,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DrainSwitchRequest {
    pub old_computer_id: Uuid,
    #[serde(default)]
    pub new_computer_id: Option<Uuid>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /api/internal/execution-environments/drain-switch` (`FP-056` §2.3.4).
pub async fn internal_drain_switch(
    State(state): State<AppState>,
    Json(req): Json<DrainSwitchRequest>,
) -> ApiResult<Json<Value>> {
    let comp_repo = ComputersRepo::new(state.pool.clone());
    let rt_repo = RuntimeRepo::new(state.pool.clone());

    let old_comp = comp_repo
        .get_by_id(req.old_computer_id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Old computer not found"))?;
    validate_computer_lifecycle_transition(
        old_comp.lifecycle_state,
        ComputerLifecycleState::Draining,
    )?;

    // 1. Transition old computer to `draining` and bump `control_epoch` to fence stale callbacks.
    let drained_comp = comp_repo
        .set_lifecycle_state(req.old_computer_id, ComputerLifecycleState::Draining, true)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Old computer not found"))?;

    // 2. Revoke active VNC viewers for all bound bots.
    let bound_bots = comp_repo
        .list_bound_bots_preservation(req.old_computer_id)
        .await?;
    let mut revoked_vnc = 0usize;
    for b in &bound_bots {
        revoked_vnc += state.vnc_proxy.revoke_bot(&b.bot_id.to_string());
    }

    // 3. Call old computer's `POST /v1/runtime/drain` carrying new `X-BotSeat-Control-Epoch`.
    let _ = call_computer_post(
        &state,
        &drained_comp,
        "/v1/runtime/drain",
        json!({
            "mode": "drain",
            "controlTokenEpoch": drained_comp.control_epoch,
            "reason": req.reason.clone().unwrap_or_else(|| "drain_switch".to_owned()),
        }),
    )
    .await;

    // 4. Mark any unconfirmed external side effects as `pending_verify` (NEVER replay blindly!).
    let pending_verify_count = rt_repo
        .mark_computer_inflight_side_effects_pending(req.old_computer_id)
        .await?;

    // 5. Mark old computer `revoked`.
    let revoked_comp = comp_repo
        .set_lifecycle_state(req.old_computer_id, ComputerLifecycleState::Revoked, false)
        .await?
        .unwrap_or(drained_comp);

    // 6. Reassign bots only if new target computer is `ready`.
    let mut reassigned = 0u64;
    if let Some(new_id) = req.new_computer_id {
        let new_comp = comp_repo
            .get_by_id(new_id)
            .await?
            .ok_or_else(|| ApiError::not_found("computer_not_found", "New computer not found"))?;
        if new_comp.lifecycle_state != ComputerLifecycleState::Ready {
            return Err(ApiError::conflict(
                "env_dedicated_unavailable",
                "Target replacement computer is not ready",
            ));
        }
        reassigned = comp_repo.reassign_bots(req.old_computer_id, new_id).await?;
    }

    Ok(Json(json!({
        "oldComputerId": revoked_comp.id,
        "lifecycleState": revoked_comp.lifecycle_state.as_str(),
        "controlEpoch": revoked_comp.control_epoch,
        "revokedVncConnections": revoked_vnc,
        "pendingVerificationSideEffects": pending_verify_count,
        "reassignedBots": reassigned,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeReclaimRequest {
    pub computer_id: Uuid,
    #[serde(default)]
    pub departing_user_id: Option<String>,
    #[serde(default)]
    pub clear_client_certificates: bool,
}

/// `POST /api/internal/execution-environments/freeze-reclaim` (`FP-056` §2.3.4).
///
/// Enforces the handover preservation gate (`409 preservation_required`) and never marks
/// `reclaimed` if `wipe-user-state` fails.
pub async fn internal_freeze_reclaim(
    State(state): State<AppState>,
    Json(req): Json<FreezeReclaimRequest>,
) -> ApiResult<Json<Value>> {
    let comp_repo = ComputersRepo::new(state.pool.clone());
    let comp = comp_repo
        .get_by_id(req.computer_id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;

    // 1. Freeze immediately and increment control_epoch.
    let frozen = comp_repo
        .set_lifecycle_state(comp.id, ComputerLifecycleState::Frozen, true)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;

    // 2. Check all bound enterprise bots for handover preservation!
    let bound = comp_repo.list_bound_bots_preservation(comp.id).await?;
    let mut unpreserved_bot_ids = Vec::new();
    let mut has_transferred_bots = false;
    let mut departing_bot_ids = Vec::new();

    for b in &bound {
        let _ = state.vnc_proxy.revoke_bot(&b.bot_id.to_string());
        match b.enterprise_lifecycle {
            EnterpriseLifecycle::Frozen | EnterpriseLifecycle::HandoverPending => {
                if !b.has_handover_manifest {
                    unpreserved_bot_ids.push(b.bot_id);
                }
            }
            EnterpriseLifecycle::Transferred => {
                has_transferred_bots = true;
            }
            EnterpriseLifecycle::Active => {}
        }
        if req
            .departing_user_id
            .as_deref()
            .is_some_and(|u| u == b.owner_user_id)
            && b.enterprise_lifecycle != EnterpriseLifecycle::Transferred
        {
            departing_bot_ids.push(b.bot_id.to_string());
        }
    }

    if !unpreserved_bot_ids.is_empty() {
        return Err(ApiError::conflict(
            "preservation_required",
            "Cannot reclaim computer while bound enterprise bots lack handover preservation manifests",
        )
        .with_details(json!({
            "computerId": comp.id,
            "unpreservedBotIds": unpreserved_bot_ids,
        })));
    }

    // 3. Move to `revoked` and execute wipe-user-state on computer (`bots_only` if transferred bots exist!).
    let revoked = comp_repo
        .set_lifecycle_state(comp.id, ComputerLifecycleState::Revoked, false)
        .await?
        .unwrap_or(frozen);

    let wipe_body = if has_transferred_bots && !departing_bot_ids.is_empty() {
        json!({
            "mode": "bots_only",
            "botIds": departing_bot_ids,
            "controlTokenEpoch": revoked.control_epoch,
            "clearClientCertificates": req.clear_client_certificates,
        })
    } else if has_transferred_bots {
        // Transferred bots exist and no departing bots left -> cannot wipe_all!
        return Err(ApiError::conflict(
            "preservation_required",
            "Transferred enterprise bots remain bound; refusing destructive wipe_all",
        ));
    } else {
        json!({
            "mode": "wipe_all",
            "controlTokenEpoch": revoked.control_epoch,
            "clearClientCertificates": req.clear_client_certificates,
        })
    };

    let wipe_resp =
        call_computer_post(&state, &revoked, "/v1/runtime/wipe-user-state", wipe_body).await?;
    let wiped_ok = wipe_resp
        .get("wiped")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !wiped_ok {
        return Err(ApiError::custom(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "env_wipe_failed",
            "Computer state wipe failed; refusing to report reclaim_ready",
            true,
        )
        .with_details(wipe_resp));
    }

    // 4. Only mark `reclaimed` after verified wipe success!
    let reclaimed = comp_repo
        .set_lifecycle_state(comp.id, ComputerLifecycleState::Reclaimed, false)
        .await?
        .unwrap_or(revoked);

    Ok(Json(json!({
        "computerId": reclaimed.id,
        "lifecycleState": reclaimed.lifecycle_state.as_str(),
        "reclaimReady": true,
        "controlEpoch": reclaimed.control_epoch,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeEmployeeRequest {
    pub owner_user_id: String,
    pub enterprise_id: String,
}

/// `POST /api/internal/execution-environments/freeze-employee`
pub async fn internal_freeze_employee(
    State(state): State<AppState>,
    Json(req): Json<FreezeEmployeeRequest>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let comps = repo
        .list_for_owner(&req.owner_user_id, Some(&req.enterprise_id))
        .await?;
    let mut frozen_ids = Vec::new();
    for c in comps {
        if c.lifecycle_state != ComputerLifecycleState::Reclaimed {
            let _ = repo
                .set_lifecycle_state(c.id, ComputerLifecycleState::Frozen, true)
                .await?;
            frozen_ids.push(c.id);
        }
    }
    // Cascade-revoke all host machines & grants owned by the frozen/offboarding employee (`FP-091`)
    let hm_repo = HostMachineGrantsRepo::new(state.pool.clone());
    let revoked_mids = hm_repo.revoke_all_for_owner(&req.owner_user_id).await?;
    state
        .host_bridge
        .cascade_revoke_machines(&revoked_mids, "employee_frozen")
        .await;
    Ok(Json(json!({
        "frozenComputerIds": frozen_ids,
        "revokedHostMachineIds": revoked_mids,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallbackVerifyRequest {
    pub computer_id: Uuid,
    pub control_epoch: i64,
}

/// `POST /api/internal/execution-environments/callback-verify` — rejects stale callbacks (`409`).
pub async fn internal_callback_verify(
    State(state): State<AppState>,
    Json(req): Json<CallbackVerifyRequest>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let comp = repo
        .get_by_id(req.computer_id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;
    if req.control_epoch < comp.control_epoch
        || matches!(
            comp.lifecycle_state,
            ComputerLifecycleState::Revoked | ComputerLifecycleState::Reclaimed
        )
    {
        return Err(ApiError::conflict(
            "env_control_token_epoch_stale",
            format!(
                "Callback epoch {} rejected; computer '{}' is at epoch {} ({})",
                req.control_epoch,
                comp.id,
                comp.control_epoch,
                comp.lifecycle_state.as_str()
            ),
        ));
    }
    Ok(Json(json!({
        "accepted": true,
        "computerId": comp.id,
        "controlEpoch": comp.control_epoch,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostMachinePolicyPatch {
    pub enabled: bool,
}

/// `PATCH /api/internal/execution-environments/host-machine-policy`
pub async fn internal_patch_host_machine_policy(
    State(state): State<AppState>,
    Json(req): Json<HostMachinePolicyPatch>,
) -> ApiResult<Json<Value>> {
    let id_repo = botseat_db::IdentityRepo::new(state.pool.clone());
    let updated = id_repo
        .upsert_setting(
            botseat_core::enums::SettingsNamespace::Features,
            &json!({ "enterpriseHostMachinesAllowed": req.enabled }),
        )
        .await?;
    if !req.enabled {
        // Policy turned off: revoke all grants globally & cascade-disconnect all active channels!
        let hm_repo = HostMachineGrantsRepo::new(state.pool.clone());
        let affected = hm_repo.revoke_all_grants_globally().await?;
        state
            .host_bridge
            .cascade_revoke_machines(&affected, "policy_disabled")
            .await;
        crate::host_bridge::grants::HostMachineGrantService::record_audit_event(
            &state.pool,
            "env.host_machine_policy_disabled",
            None,
            json!({ "revokedMachines": affected.len() }),
        )
        .await;
    }
    Ok(Json(json!({
        "enterpriseHostMachinesAllowed": req.enabled,
        "version": updated.version,
    })))
}

/// `POST /api/internal/execution-environments/{id}/health-probe`
pub async fn internal_health_probe(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = ComputersRepo::new(state.pool.clone());
    let comp = repo
        .get_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("computer_not_found", "Computer not found"))?;
    let healthy = state.computer.probe_health(&comp.base_url).await;
    let updated = repo.record_heartbeat(id, Utc::now(), healthy).await?;
    Ok(Json(json!({
        "computerId": id,
        "healthy": healthy,
        "lifecycleState": updated.map(|u| u.lifecycle_state.as_str()),
    })))
}

// --- Controlled Host Machine Grants (`/api/host-machine-grants`) ---

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateHostGrantRequest {
    pub machine_id: Uuid,
    pub scope_type: String,
    pub scope_id: String,
    #[serde(default)]
    pub allowed_capabilities: Vec<String>,
    #[serde(default)]
    pub allow_browser_egress: bool,
    #[serde(default)]
    pub allow_host_shell: bool,
    #[serde(default)]
    pub allow_file_transfer: bool,
    #[serde(default)]
    pub allow_screen_control: bool,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListHostGrantsQuery {
    #[serde(default)]
    pub machine_id: Option<Uuid>,
    #[serde(default)]
    pub include_revoked: bool,
}

/// `GET /api/host-machine-grants`
pub async fn list_host_machine_grants(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<ListHostGrantsQuery>,
) -> ApiResult<Json<Value>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine_pk = match q.machine_id {
        Some(mid) => repo.get_host_machine_by_any_id(mid).await?.map(|m| m.id),
        None => None,
    };
    let grants = repo
        .list_grants_filtered(&auth.user_id, machine_pk, q.include_revoked)
        .await?;
    Ok(Json(json!({ "grants": grants })))
}

/// `POST /api/host-machine-grants`
pub async fn create_host_machine_grant(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CreateHostGrantRequest>,
) -> ApiResult<Json<HostMachineGrant>> {
    if state.config.is_enterprise()
        && !crate::host_bridge::grants::HostMachineGrantService::is_enterprise_host_machine_allowed(
            &state.pool,
            true,
        )
        .await?
    {
        return Err(ApiError::forbidden(
            "env_host_machine_unauthorized",
            "Enterprise host-machine policy is disabled",
        ));
    }
    if !matches!(req.scope_type.as_str(), "task" | "bot") || req.scope_id.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_grant_scope",
            "scopeType must be 'task' or 'bot' with a non-empty scopeId",
        ));
    }
    if req.allowed_capabilities.is_empty() && !req.allow_screen_control {
        return Err(ApiError::bad_request(
            "invalid_grant_capabilities",
            "allowedCapabilities must not be empty",
        ));
    }
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let machine = repo
        .get_host_machine_by_any_id(req.machine_id)
        .await?
        .ok_or_else(|| ApiError::not_found("host_machine_not_found", "Host machine not found"))?;
    if machine.owner_user_id != auth.user_id {
        return Err(ApiError::forbidden(
            "env_host_machine_unauthorized",
            "Not owner of this host machine",
        ));
    }
    if req.scope_type == "bot"
        && let Ok(bot_uuid) = Uuid::parse_str(req.scope_id.trim())
        && let Some(bot_owner) =
            sqlx::query_scalar::<_, String>("SELECT owner_user_id FROM bots WHERE id = $1")
                .bind(bot_uuid)
                .fetch_optional(&state.pool)
                .await?
        && bot_owner != machine.owner_user_id
    {
        return Err(ApiError::forbidden(
            "env_host_machine_unauthorized",
            "Target bot does not belong to the owner of this host machine",
        ));
    }

    let mut caps = Vec::new();
    for c in req.allowed_capabilities {
        let trimmed = c.trim();
        if !trimmed.is_empty() && !caps.iter().any(|existing| existing == trimmed) {
            caps.push(trimmed.to_owned());
        }
    }
    if req.allow_screen_control
        && !caps.iter().any(|c| {
            c == "*"
                || c.eq_ignore_ascii_case("HostScreen")
                || c.eq_ignore_ascii_case("screen_control")
                || c.eq_ignore_ascii_case("allow_screen_control")
        })
    {
        caps.push("HostScreen".to_owned());
    }
    if caps.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_grant_capabilities",
            "allowedCapabilities must contain at least one non-empty capability",
        ));
    }

    let now = Utc::now();
    let grant = HostMachineGrant {
        id: new_uuid_v7(),
        machine_id: machine.id,
        owner_user_id: auth.user_id,
        scope_type: req.scope_type,
        scope_id: req.scope_id,
        allowed_capabilities: caps,
        allow_browser_egress: req.allow_browser_egress,
        allow_host_shell: req.allow_host_shell,
        allow_file_transfer: req.allow_file_transfer,
        expires_at: req.expires_at,
        revoked_at: None,
        created_at: now,
        updated_at: now,
    };
    repo.insert_grant(&grant).await?;

    let audit_payload =
        crate::host_bridge::grants::HostMachineGrantService::sanitized_grant_audit_payload(
            &grant,
            machine.machine_id,
        );
    crate::host_bridge::grants::HostMachineGrantService::record_audit_event(
        &state.pool,
        "env.host_machine_grant_created",
        Some(grant.id.to_string()),
        audit_payload,
    )
    .await;

    Ok(Json(grant))
}

/// `DELETE /api/host-machine-grants/{id}`
pub async fn revoke_host_machine_grant(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let revoked_opt = repo.revoke_grant_returning(id, &auth.user_id).await?;
    let Some((grant, external_machine_id)) = revoked_opt else {
        return Err(ApiError::not_found(
            "host_machine_grant_not_found",
            "Host machine grant not found",
        ));
    };

    // Second-level cascade revocation across relay, browser egress, screen stream, and FP-098 jobs/transfers!
    state
        .host_bridge
        .cascade_revoke_machine(external_machine_id, "grant_revoked")
        .await;

    let audit_payload =
        crate::host_bridge::grants::HostMachineGrantService::sanitized_grant_audit_payload(
            &grant,
            external_machine_id,
        );
    crate::host_bridge::grants::HostMachineGrantService::record_audit_event(
        &state.pool,
        "env.host_machine_grant_revoked",
        Some(grant.id.to_string()),
        audit_payload,
    )
    .await;

    Ok(Json(json!({
        "revoked": true,
        "grantId": grant.id,
        "machineId": external_machine_id,
        "revokedAt": grant.revoked_at,
    })))
}

fn resolve_computer_token(state: &AppState, comp: &Computer) -> Option<String> {
    if let Some(enc) = comp.control_token_enc.as_deref()
        && let Ok(plain) = decrypt_secret(&state.config.auth_secret, enc)
        && let Ok(s) = String::from_utf8(plain)
        && !s.is_empty()
    {
        return Some(s);
    }
    state.config.computer_control_token.clone()
}

async fn call_computer_post(
    state: &AppState,
    comp: &Computer,
    path: &str,
    body: Value,
) -> ApiResult<Value> {
    let url = format!("{}{}", comp.base_url.trim_end_matches('/'), path);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let mut req = client
        .post(&url)
        .header("X-BotSeat-Control-Epoch", comp.control_epoch.to_string())
        .json(&body);
    if let Some(tok) = resolve_computer_token(state, comp) {
        req = req.bearer_auth(tok);
    }
    let resp = req.send().await.map_err(|e| {
        ApiError::unavailable(
            "computer_unreachable",
            format!("Computer call to '{url}' failed: {e}"),
        )
    })?;
    let val = resp
        .json::<Value>()
        .await
        .unwrap_or_else(|_| json!({ "wiped": false, "error": "invalid_json" }));
    Ok(val)
}
