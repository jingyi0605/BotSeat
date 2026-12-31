//! Computer private-network firewall settings (CAS `expectedRevision`), internal computer display
//! & policy endpoints, and top-level Bot two-stage `approval_requests` workflow (`FP-052`, `FP-053`).

use axum::Json;
use axum::extract::{Extension, Query, State};
use botseat_core::enums::{ApprovalKind, ApprovalStatus, ComputerRole, SettingsNamespace};
use botseat_core::models::ApprovalRequest;
use botseat_core::network_policy::{
    ComputerDisplayConfig, ComputerDisplaySetting, ComputerNetworkPolicy,
    ComputerNetworkPolicyMode, ComputerNetworkPolicyRule, ComputerNetworkPolicySetting,
    merge_bot_policy_proposal, normalize_network_policy_rules,
};
use botseat_core::new_uuid_v7;
use botseat_db::{ComputersRepo, IdentityRepo, PluginRepo};
use chrono::{Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::spec007::execution_environment::resolve_computer_token;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerQuery {
    #[serde(default)]
    pub computer_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchNetworkPolicyRequest {
    #[serde(default)]
    pub computer_id: Option<String>,
    pub mode: ComputerNetworkPolicyMode,
    #[serde(default)]
    pub rules: Vec<ComputerNetworkPolicyRule>,
    pub expected_revision: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutComputerDisplayRequest {
    #[serde(default)]
    pub computer_id: Option<String>,
    pub width: u32,
    pub height: u32,
}

async fn resolve_target_computer_endpoint(
    state: &AppState,
    auth: Option<&AuthContext>,
    computer_id: Option<&str>,
) -> Option<(String, Option<String>)> {
    let repo = ComputersRepo::new(state.pool.clone());
    if let Some(cid_str) = computer_id.map(str::trim).filter(|s| !s.is_empty()) {
        let Ok(cid) = Uuid::parse_str(cid_str) else {
            return None;
        };
        let Ok(Some(comp)) = repo.get_by_id(cid).await else {
            return None;
        };
        if let Some(a) = auth
            && comp.owner_user_id != a.user_id
        {
            return None;
        }
        let tok = resolve_computer_token(state, &comp);
        return Some((comp.base_url, tok));
    }
    if let Some(a) = auth
        && let Ok(list) = repo
            .list_for_owner(&a.user_id, a.enterprise_id.as_deref())
            .await
    {
        if let Some(comp) = list
            .iter()
            .find(|c| c.role == ComputerRole::Default)
            .or_else(|| list.first())
        {
            let tok = resolve_computer_token(state, comp);
            return Some((comp.base_url.clone(), tok));
        }
        if !state.config.is_enterprise()
            && repo
                .is_default_auto_seed_dismissed(&a.user_id)
                .await
                .unwrap_or(false)
        {
            return None;
        }
    }
    state
        .config
        .computer_base_url
        .clone()
        .map(|u| (u, state.config.computer_control_token.clone()))
}

async fn fetch_computer_policy_runtime(
    state: &AppState,
    auth: Option<&AuthContext>,
    computer_id: Option<&str>,
) -> Value {
    let Some((base_url, token)) = resolve_target_computer_endpoint(state, auth, computer_id).await
    else {
        return json!({
            "state": "unavailable",
            "appliedRevision": null,
            "modelEndpointCount": 0,
            "error": null,
        });
    };
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let url = format!(
        "{}/v1/computer-network-policy",
        base_url.trim_end_matches('/')
    );
    let mut req = client.get(&url);
    if let Some(t) = token.as_deref().filter(|s| !s.is_empty()) {
        req = req.bearer_auth(t);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(status) = resp.json::<Value>().await {
                let applied_rev = status.get("appliedRevision").and_then(|v| v.as_i64());
                let last_err = status
                    .get("lastError")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let model_cnt = status
                    .get("modelEndpoints")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .or_else(|| {
                        status
                            .get("modelEndpointCount")
                            .and_then(|v| v.as_u64())
                            .map(|n| n as usize)
                    })
                    .unwrap_or(0);
                let rt_state = if last_err.is_some() {
                    "error"
                } else if applied_rev.is_some() {
                    "applied"
                } else {
                    "pending"
                };
                return json!({
                    "state": rt_state,
                    "appliedRevision": applied_rev,
                    "modelEndpointCount": model_cnt,
                    "error": last_err,
                });
            }
            json!({
                "state": "pending",
                "appliedRevision": null,
                "modelEndpointCount": 0,
                "error": null,
            })
        }
        _ => json!({
            "state": "unavailable",
            "appliedRevision": null,
            "modelEndpointCount": 0,
            "error": null,
        }),
    }
}

async fn push_policy_to_computer(
    state: &AppState,
    auth: Option<&AuthContext>,
    computer_id: Option<&str>,
    policy: &ComputerNetworkPolicy,
) -> Value {
    let Some((base_url, token)) = resolve_target_computer_endpoint(state, auth, computer_id).await
    else {
        return json!({
            "state": "pending",
            "appliedRevision": null,
            "modelEndpointCount": 0,
            "error": null,
        });
    };
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(4))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let url = format!(
        "{}/v1/computer-network-policy/apply",
        base_url.trim_end_matches('/')
    );
    let mut req = client.post(&url).json(&json!({
        "policy": policy,
        "modelBaseUrls": [],
    }));
    if let Some(t) = token.as_deref().filter(|s| !s.is_empty()) {
        req = req.bearer_auth(t);
    }
    match req.send().await {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(body) = resp.json::<Value>().await {
                let status = body.get("status").unwrap_or(&body);
                let applied_rev = status
                    .get("appliedRevision")
                    .and_then(|v| v.as_i64())
                    .or(Some(policy.revision));
                let model_cnt = status
                    .get("modelEndpoints")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                let last_err = status
                    .get("lastError")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                return json!({
                    "state": if last_err.is_some() { "error" } else { "applied" },
                    "appliedRevision": applied_rev,
                    "modelEndpointCount": model_cnt,
                    "error": last_err,
                });
            }
            json!({
                "state": "applied",
                "appliedRevision": policy.revision,
                "modelEndpointCount": 0,
                "error": null,
            })
        }
        Ok(resp) => {
            let err_msg = resp
                .json::<Value>()
                .await
                .ok()
                .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_owned))
                .unwrap_or_else(|| "Computer could not apply the policy".to_owned());
            json!({
                "state": "error",
                "appliedRevision": null,
                "modelEndpointCount": 0,
                "error": err_msg,
            })
        }
        Err(_) => json!({
            "state": "pending",
            "appliedRevision": null,
            "modelEndpointCount": 0,
            "error": null,
        }),
    }
}

/// `GET /api/server-settings/computer-network-policy`
pub async fn get_network_policy(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Query(q): Query<ComputerQuery>,
) -> ApiResult<Json<Value>> {
    let pol = load_effective_network_policy(&state.pool, q.computer_id.as_deref()).await?;
    let runtime = fetch_computer_policy_runtime(
        &state,
        auth.as_ref().map(|e| &e.0),
        q.computer_id.as_deref(),
    )
    .await;
    Ok(Json(json!({
        "mode": pol.mode,
        "rules": pol.rules,
        "revision": pol.revision,
        "policy": pol,
        "runtime": runtime,
    })))
}

/// `PATCH /api/server-settings/computer-network-policy` (CAS `expectedRevision` -> 409 on conflict).
pub async fn patch_network_policy(
    State(state): State<AppState>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<PatchNetworkPolicyRequest>,
) -> ApiResult<Json<Value>> {
    let normalized = normalize_network_policy_rules(&req.rules)?;
    // Spec 017: enforce `computer_network.*` enterprise policy before applying CAS mutation.
    if state.config.is_enterprise() {
        if req.mode == ComputerNetworkPolicyMode::Lan {
            state.enterprise_policy.check_computer_network(
                true,
                botseat_core::enterprise::ComputerNetworkOp::SetLanMode,
            )?;
        }
        for rule in &normalized {
            state.enterprise_policy.check_computer_network(
                true,
                botseat_core::enterprise::ComputerNetworkOp::AllowCidr(&rule.cidr),
            )?;
        }
    }
    let updated = apply_network_policy_cas(
        &state.pool,
        req.computer_id.as_deref(),
        req.mode,
        normalized,
        req.expected_revision,
    )
    .await?;
    let runtime = push_policy_to_computer(
        &state,
        auth.as_ref().map(|e| &e.0),
        req.computer_id.as_deref(),
        &updated,
    )
    .await;
    Ok(Json(json!({
        "mode": updated.mode,
        "rules": updated.rules,
        "revision": updated.revision,
        "policy": updated,
        "runtime": runtime,
    })))
}

/// `GET /api/server-settings/computer-display`
pub async fn get_computer_display(
    State(state): State<AppState>,
    Query(q): Query<ComputerQuery>,
) -> ApiResult<Json<ComputerDisplayConfig>> {
    let repo = IdentityRepo::new(state.pool.clone());
    let setting = repo
        .get_setting(SettingsNamespace::ComputerDisplay)
        .await?
        .and_then(|s| serde_json::from_value::<ComputerDisplaySetting>(s.value).ok())
        .unwrap_or_default();
    let cfg = q
        .computer_id
        .as_deref()
        .and_then(|cid| setting.by_computer.get(cid).copied())
        .unwrap_or(setting.default);
    Ok(Json(cfg))
}

/// `PUT` / `PATCH /api/server-settings/computer-display`
pub async fn put_computer_display(
    State(state): State<AppState>,
    Query(q): Query<ComputerQuery>,
    Json(req): Json<PutComputerDisplayRequest>,
) -> ApiResult<Json<ComputerDisplayConfig>> {
    let cfg = ComputerDisplayConfig {
        width: req.width,
        height: req.height,
    };
    cfg.validate()?;

    let target_computer_id = req.computer_id.or(q.computer_id);
    let repo = IdentityRepo::new(state.pool.clone());
    let existing = repo.get_setting(SettingsNamespace::ComputerDisplay).await?;
    let (db_version, mut setting) = match existing {
        Some(row) => (
            row.version,
            serde_json::from_value::<ComputerDisplaySetting>(row.value).unwrap_or_default(),
        ),
        None => (0, ComputerDisplaySetting::default()),
    };
    if let Some(cid) = target_computer_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        setting.by_computer.insert(cid.to_owned(), cfg);
    } else {
        setting.default = cfg;
    }
    let val = serde_json::to_value(&setting).map_err(|e| {
        ApiError::bad_request(
            "serialize_error",
            format!("Failed to serialize display setting: {e}"),
        )
    })?;
    let cas = repo
        .cas_update_setting(SettingsNamespace::ComputerDisplay, db_version, &val)
        .await?;
    if cas.is_none() {
        return Err(ApiError::conflict(
            "display_setting_conflict",
            "Concurrent update to computer_display detected",
        ));
    }
    Ok(Json(cfg))
}

/// `GET /api/internal/computer-network-policy`
pub async fn get_internal_network_policy(
    State(state): State<AppState>,
    Query(q): Query<ComputerQuery>,
) -> ApiResult<Json<ComputerNetworkPolicy>> {
    let pol = load_effective_network_policy(&state.pool, q.computer_id.as_deref()).await?;
    Ok(Json(pol))
}

/// `GET /api/internal/computer-display`
pub async fn get_internal_computer_display(
    State(state): State<AppState>,
    Query(q): Query<ComputerQuery>,
) -> ApiResult<Json<ComputerDisplayConfig>> {
    let repo = IdentityRepo::new(state.pool.clone());
    let setting = repo
        .get_setting(SettingsNamespace::ComputerDisplay)
        .await?
        .and_then(|s| serde_json::from_value::<ComputerDisplaySetting>(s.value).ok())
        .unwrap_or_default();
    let cfg = q
        .computer_id
        .as_deref()
        .and_then(|cid| setting.by_computer.get(cid).copied())
        .unwrap_or(setting.default);
    Ok(Json(cfg))
}

pub async fn load_effective_network_policy(
    pool: &PgPool,
    computer_id: Option<&str>,
) -> ApiResult<ComputerNetworkPolicy> {
    let repo = IdentityRepo::new(pool.clone());
    let setting = repo
        .get_setting(SettingsNamespace::ComputerNetworkPolicy)
        .await?
        .and_then(|s| serde_json::from_value::<ComputerNetworkPolicySetting>(s.value).ok())
        .unwrap_or_default();
    let pol = computer_id
        .and_then(|cid| setting.by_computer.get(cid).cloned())
        .unwrap_or(setting.global);
    Ok(pol)
}

pub async fn apply_network_policy_cas(
    pool: &PgPool,
    computer_id: Option<&str>,
    mode: ComputerNetworkPolicyMode,
    normalized_rules: Vec<ComputerNetworkPolicyRule>,
    expected_revision: i64,
) -> ApiResult<ComputerNetworkPolicy> {
    let repo = IdentityRepo::new(pool.clone());
    let existing_row = repo
        .get_setting(SettingsNamespace::ComputerNetworkPolicy)
        .await?;
    let (db_version, mut setting) = match existing_row {
        Some(row) => (
            row.version,
            serde_json::from_value::<ComputerNetworkPolicySetting>(row.value).unwrap_or_default(),
        ),
        None => (0, ComputerNetworkPolicySetting::default()),
    };

    let current = computer_id
        .and_then(|cid| setting.by_computer.get(cid).cloned())
        .unwrap_or_else(|| setting.global.clone());

    if current.revision != expected_revision {
        return Err(ApiError::conflict(
            "network_policy_revision_conflict",
            format!(
                "Expected policy revision {}, but current revision is {}",
                expected_revision, current.revision
            ),
        )
        .with_details(json!({
            "expectedRevision": expected_revision,
            "currentRevision": current.revision,
        })));
    }

    let next_policy = ComputerNetworkPolicy {
        mode,
        rules: normalized_rules,
        revision: current.revision + 1,
    };

    if let Some(cid) = computer_id {
        setting
            .by_computer
            .insert(cid.to_owned(), next_policy.clone());
    } else {
        setting.global = next_policy.clone();
    }

    let val = serde_json::to_value(&setting).map_err(|e| {
        ApiError::bad_request(
            "serialize_error",
            format!("Failed to serialize policy: {e}"),
        )
    })?;
    let cas = repo
        .cas_update_setting(SettingsNamespace::ComputerNetworkPolicy, db_version, &val)
        .await?;
    if cas.is_none() {
        return Err(ApiError::conflict(
            "network_policy_revision_conflict",
            "Concurrent update to computer_network_policy detected",
        ));
    }
    Ok(next_policy)
}

/// Top-level Bot two-stage firewall approval workflow (`FP-053` §2.3.3):
/// 1. `propose` -> creates `approval_requests` (`kind='computer_network_policy'`, `status='verification_pending'`) locking merged rules snapshot.
/// 2. `verify` -> transitions `verification_pending` -> `approval_pending`.
/// 3. `approve` -> transitions `approval_pending` -> `approved`.
/// 4. `consume` -> verifies bot/channel/expiry/single-use and atomically applies policy CAS + marks `consumed`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotNetworkPolicyProposal {
    pub owner_user_id: String,
    pub bot_id: Uuid,
    pub run_id: Uuid,
    pub channel_id: Uuid,
    pub source_call_id: String,
    pub is_top_level_bot: bool,
    pub computer_id: Option<String>,
    pub requested_mode: ComputerNetworkPolicyMode,
    pub additional_rules: Vec<ComputerNetworkPolicyRule>,
}

pub struct BotNetworkPolicyApprovalService {
    pool: PgPool,
}

impl BotNetworkPolicyApprovalService {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Stage 1: Create locked `verification_pending` approval card (idempotent on `source_call_id`).
    pub async fn propose(&self, req: &BotNetworkPolicyProposal) -> ApiResult<ApprovalRequest> {
        if !req.is_top_level_bot {
            return Err(ApiError::forbidden(
                "subagent_network_policy_forbidden",
                "Only top-level user bots may propose computer network policy updates",
            ));
        }

        let plugin_repo = PluginRepo::new(self.pool.clone());
        if let Some(existing) = plugin_repo
            .get_approval_by_source_call(&req.source_call_id)
            .await?
        {
            return Ok(existing);
        }

        let current = load_effective_network_policy(&self.pool, req.computer_id.as_deref()).await?;
        let merged_rules =
            merge_bot_policy_proposal(&current, req.requested_mode, &req.additional_rules)?;

        let now = Utc::now();
        let approval = ApprovalRequest {
            id: new_uuid_v7(),
            kind: ApprovalKind::ComputerNetworkPolicy,
            owner_user_id: req.owner_user_id.clone(),
            bot_id: Some(req.bot_id),
            run_id: Some(req.run_id),
            channel_id: Some(req.channel_id),
            message_id: None,
            source_call_id: Some(req.source_call_id.clone()),
            status: ApprovalStatus::VerificationPending,
            policy_version: Some(current.revision),
            read_lease_digest: None,
            request_payload: json!({
                "channelId": req.channel_id,
                "sourceRunId": req.run_id,
                "sourceCallId": req.source_call_id,
                "computerId": req.computer_id,
                "expectedRevision": current.revision,
                "mode": req.requested_mode,
                "mergedRules": merged_rules,
                "widgetMessageId": null,
            }),
            decision_payload: None,
            expires_at: Some(now + ChronoDuration::minutes(30)),
            decided_at: None,
            consumed_at: None,
            created_at: now,
            updated_at: now,
        };
        plugin_repo.insert_approval_request(&approval).await?;
        Ok(approval)
    }

    /// Stage 2: Owner clicks "Verify Policy" (`verification_pending` -> `approval_pending`).
    pub async fn verify_by_owner(
        &self,
        approval_id: Uuid,
        owner_user_id: &str,
    ) -> ApiResult<ApprovalRequest> {
        let plugin_repo = PluginRepo::new(self.pool.clone());
        let existing = plugin_repo
            .get_approval_request(approval_id)
            .await?
            .ok_or_else(|| {
                ApiError::not_found("approval_not_found", "Approval request not found")
            })?;
        if existing.owner_user_id != owner_user_id {
            return Err(ApiError::forbidden(
                "forbidden",
                "Only the bot owner may verify network policy proposals",
            ));
        }
        plugin_repo
            .transition_approval_status(
                approval_id,
                ApprovalStatus::VerificationPending,
                ApprovalStatus::ApprovalPending,
                None,
                false,
            )
            .await?
            .ok_or_else(|| {
                ApiError::conflict(
                    "invalid_approval_state",
                    "Approval is not in verification_pending state",
                )
            })
    }

    /// Stage 3: Owner approves final authorization card (`approval_pending` -> `approved`).
    pub async fn approve_by_owner(
        &self,
        approval_id: Uuid,
        owner_user_id: &str,
    ) -> ApiResult<ApprovalRequest> {
        let plugin_repo = PluginRepo::new(self.pool.clone());
        let existing = plugin_repo
            .get_approval_request(approval_id)
            .await?
            .ok_or_else(|| {
                ApiError::not_found("approval_not_found", "Approval request not found")
            })?;
        if existing.owner_user_id != owner_user_id {
            return Err(ApiError::forbidden(
                "forbidden",
                "Only the bot owner may approve network policy proposals",
            ));
        }
        plugin_repo
            .transition_approval_status(
                approval_id,
                ApprovalStatus::ApprovalPending,
                ApprovalStatus::Approved,
                Some(&json!({ "approvedBy": owner_user_id })),
                false,
            )
            .await?
            .ok_or_else(|| {
                ApiError::conflict(
                    "invalid_approval_state",
                    "Approval must complete verification_pending -> approval_pending before approval",
                )
            })
    }

    /// Stage 4: Bot consumes approved snapshot once, applying the locked rules via CAS.
    pub async fn consume_and_apply(
        &self,
        approval_id: Uuid,
        bot_id: Uuid,
        channel_id: Uuid,
    ) -> ApiResult<ComputerNetworkPolicy> {
        let plugin_repo = PluginRepo::new(self.pool.clone());
        let existing = plugin_repo
            .get_approval_request(approval_id)
            .await?
            .ok_or_else(|| {
                ApiError::not_found("approval_not_found", "Approval request not found")
            })?;

        if existing.kind != ApprovalKind::ComputerNetworkPolicy
            || existing.bot_id != Some(bot_id)
            || existing.channel_id != Some(channel_id)
        {
            return Err(ApiError::forbidden(
                "approval_scope_mismatch",
                "Approval does not match bot or channel",
            ));
        }
        if let Some(exp) = existing.expires_at
            && exp <= Utc::now()
        {
            return Err(ApiError::conflict(
                "approval_expired",
                "Approval request expired",
            ));
        }

        // Atomically transition `approved` -> `consumed` BEFORE mutating settings (single-use!).
        let consumed = plugin_repo
            .transition_approval_status(
                approval_id,
                ApprovalStatus::Approved,
                ApprovalStatus::Consumed,
                None,
                true,
            )
            .await?;
        if consumed.is_none() {
            return Err(ApiError::conflict(
                "approval_not_consumable",
                "Approval is not approved or has already been consumed",
            ));
        }

        let payload = &existing.request_payload;
        let expected_rev = payload
            .get("expectedRevision")
            .and_then(|v| v.as_i64())
            .unwrap_or(1);
        let mode: ComputerNetworkPolicyMode = payload
            .get("mode")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or(ComputerNetworkPolicyMode::Allowlist);
        let merged_rules: Vec<ComputerNetworkPolicyRule> = payload
            .get("mergedRules")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let computer_id = payload
            .get("computerId")
            .and_then(|v| v.as_str())
            .map(str::to_owned);

        apply_network_policy_cas(
            &self.pool,
            computer_id.as_deref(),
            mode,
            merged_rules,
            expected_rev,
        )
        .await
    }
}
