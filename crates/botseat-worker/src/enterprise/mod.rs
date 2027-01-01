//! Enterprise background synchronization, startup ownership reconciliation (Fail-Closed),
//! retired-agent cleanup retries, and best-effort built-in plugin catalog sync (`Spec 011`, `FP-079`..`FP-082`).
//!
//! Strictly uses canonical `x-botseat-*` and `x-hub-internal-token` headers.
//! Zero Hub calls are ever made in personal mode.

use std::time::Duration;

use botseat_core::CoreError;
use botseat_core::enterprise::{
    EffectivePolicySnapshot, EnterprisePolicyDirective, EnterpriseRuntimePolicy,
    find_unknown_mandatory_policies,
};
use botseat_core::enums::SpacePolicyState;
use botseat_db::{
    DbError, HubAuthoritativeBotRecord, OwnershipReconcileReport, Spec011AssetsRepo,
    Spec011CollabRepo, Spec011HandoverRepo, Spec011PluginRepo,
};
use botseat_plugins::{
    EnterprisePluginHubConfig, EnterprisePluginPolicyService, default_builtin_plugin_catalog,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tracing::{error, info, warn};
use uuid::Uuid;

/// Default consecutive Hub directive poll failures before downgrading runtime `policyState`
/// to `paused_unverified`.
pub const DIRECTIVE_POLL_DEGRADE_THRESHOLD: u32 = 2;

#[derive(Debug, Clone)]
pub struct EnterpriseSyncConfig {
    pub enterprise_id: String,
    pub hub_url: String,
    pub hub_instance_token: Option<String>,
    pub instance_id: Option<String>,
    pub owner_user_id: Option<String>,
}

/// Send only an activity bit. A live execution lease covers both chat and background work.
pub async fn report_instance_presence(
    pool: &PgPool,
    cfg: &EnterpriseSyncConfig,
) -> Result<(), DbError> {
    let (Some(owner), Some(instance), Some(token)) = (
        cfg.owner_user_id.as_deref(),
        cfg.instance_id.as_deref(),
        cfg.hub_instance_token.as_deref(),
    ) else {
        return Ok(());
    };
    let working: bool = sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM bot_run_leases l JOIN bots b ON b.id = l.bot_id
           WHERE l.expires_at > NOW() AND b.owner_user_id = $1
             AND b.space_type = 'enterprise' AND b.status = 'active'
             AND b.enterprise_lifecycle = 'active'
         )",
    )
    .bind(owner)
    .fetch_one(pool)
    .await?;

    let url = format!(
        "{}/api/v1/internal/instances/presence",
        cfg.hub_url.trim_end_matches('/')
    );
    reqwest::Client::new()
        .post(url)
        .timeout(Duration::from_secs(2))
        .header("x-hub-internal-token", token)
        .header("x-botseat-enterprise-id", &cfg.enterprise_id)
        .header("x-botseat-member-id", owner)
        .header("x-botseat-instance-id", instance)
        .json(&json!({"working": working}))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|err| {
            DbError::Core(CoreError::unavailable(
                "presence_unavailable",
                format!("Instance presence report failed: {err}"),
            ))
        })?;
    Ok(())
}

/// Startup authoritative ownership reconciliation (`FP-080` Req 5.6).
/// Single attempt against Hub `POST /api/v1/internal/handovers/reconcile-ownership`.
pub async fn reconcile_enterprise_ownership_on_startup(
    pool: &PgPool,
    cfg: &EnterpriseSyncConfig,
) -> Result<OwnershipReconcileReport, DbError> {
    let repo = Spec011HandoverRepo::new(pool.clone());
    let local_bots = repo.list_enterprise_bots_for_reconcile().await?;

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let url = format!(
        "{}/api/v1/internal/handovers/reconcile-ownership",
        cfg.hub_url.trim_end_matches('/')
    );
    let bots_json: Vec<Value> = local_bots
        .iter()
        .map(|(id, owner, epoch, lc)| {
            json!({
                "botId": id,
                "ownerUserId": owner,
                "ownershipEpoch": epoch,
                "lifecycle": lc,
            })
        })
        .collect();
    let mut req = client
        .post(&url)
        .header("x-botseat-enterprise-id", &cfg.enterprise_id)
        .json(&json!({
            "enterpriseId": cfg.enterprise_id,
            "instanceId": cfg.instance_id,
            "bots": bots_json,
        }));
    if let Some(tok) = cfg.hub_instance_token.as_deref() {
        req = req.header("x-hub-internal-token", tok);
    }
    if let Some(inst) = cfg.instance_id.as_deref() {
        req = req.header("x-botseat-instance-id", inst);
    }

    let resp = req.send().await.map_err(|e| {
        DbError::Core(CoreError::unavailable(
            "authority_unverified",
            format!("Startup ownership reconciliation could not reach Hub: {e}"),
        ))
    })?;
    if !resp.status().is_success() {
        return Err(DbError::Core(CoreError::unavailable(
            "authority_unverified",
            format!(
                "Startup ownership reconciliation failed with HTTP {}",
                resp.status().as_u16()
            ),
        )));
    }

    let val: Value = resp.json().await.map_err(|_| {
        DbError::Core(CoreError::unavailable(
            "authority_unverified",
            "Malformed JSON from Hub reconcile-ownership",
        ))
    })?;
    let raw_arr = val
        .get("authoritativeBots")
        .or_else(|| val.get("bots"))
        .cloned()
        .unwrap_or_else(|| json!([]));
    let authoritative: Vec<HubAuthoritativeBotRecord> = serde_json::from_value(raw_arr)?;

    let report = repo
        .reconcile_ownership(
            &cfg.enterprise_id,
            cfg.owner_user_id.as_deref(),
            &authoritative,
        )
        .await?;
    info!(
        ?report,
        "Completed startup enterprise ownership reconciliation"
    );
    Ok(report)
}

/// Fail-Closed startup ownership reconciliation with bounded exponential backoff (`P1-1`).
///
/// - Retries up to `max_attempts` (minimum 1) with `base_backoff * 2^(attempt-1)`.
/// - On success: marks `runtime_policy.mark_ownership_reconciled()` so background consumption opens.
/// - On exhaustion: marks `runtime_policy.mark_ownership_unverified()` (`policyState = paused_unverified`,
///   blocking all background job queue claiming & routine execution), marks in-flight enterprise runs
///   with `pause_reason_code = 'authority_unverified'`, and returns `Err(authority_unverified)`.
pub async fn enforce_startup_ownership_reconciliation_fail_closed(
    pool: &PgPool,
    cfg: &EnterpriseSyncConfig,
    runtime_policy: &EnterpriseRuntimePolicy,
    max_attempts: u32,
    base_backoff: Duration,
) -> Result<OwnershipReconcileReport, DbError> {
    let attempts = max_attempts.max(1);
    let mut last_err: Option<DbError> = None;

    for attempt in 1..=attempts {
        match reconcile_enterprise_ownership_on_startup(pool, cfg).await {
            Ok(report) => {
                runtime_policy.mark_ownership_reconciled();
                return Ok(report);
            }
            Err(err) => {
                warn!(
                    attempt,
                    max_attempts = attempts,
                    enterprise_id = %cfg.enterprise_id,
                    error = %err,
                    "Enterprise startup ownership reconciliation attempt failed"
                );
                last_err = Some(err);
                if attempt < attempts {
                    let delay = base_backoff.saturating_mul(1u32 << (attempt - 1).min(4));
                    tokio::time::sleep(delay).await;
                }
            }
        }
    }

    // Fail-Closed: lock runtime policy to `paused_unverified` and block background consumption!
    runtime_policy.mark_ownership_unverified();

    // Pause any lingering active enterprise runs so no unverified/stale-epoch bot can resume blindly
    if let Err(db_err) = sqlx::query(
        r#"
        UPDATE runs r
        SET status = 'interrupted',
            pause_reason_code = 'authority_unverified',
            updated_at = now()
        FROM bots b
        WHERE r.bot_id = b.id
          AND b.space_type = 'enterprise'
          AND r.status IN ('queued', 'running')
        "#,
    )
    .execute(pool)
    .await
    {
        error!(
            error = %db_err,
            "Failed to mark unverified enterprise runs interrupted during Fail-Closed startup"
        );
    }

    error!(
        enterprise_id = %cfg.enterprise_id,
        "Enterprise startup ownership reconciliation exhausted; entering Fail-Closed paused_unverified state and blocking background consumption"
    );

    Err(last_err.unwrap_or_else(|| {
        DbError::Core(CoreError::unavailable(
            "authority_unverified",
            "Enterprise ownership authority could not be verified on startup",
        ))
    }))
}

/// Best-effort startup sync of built-in plugin catalog metadata to Hub (`FP-082` Req 7.2).
/// Never blocks daemon boot; logs warning on failure.
pub async fn sync_builtin_plugin_catalog_best_effort(cfg: &EnterpriseSyncConfig) {
    let svc = EnterprisePluginPolicyService::new();
    let hub_cfg = EnterprisePluginHubConfig {
        is_enterprise: true,
        hub_url: Some(cfg.hub_url.clone()),
        enterprise_id: Some(cfg.enterprise_id.clone()),
        hub_instance_token: cfg.hub_instance_token.clone(),
        policy_ttl_ms: 30_000,
    };
    let items = default_builtin_plugin_catalog();
    if let Err(err) = svc.sync_builtin_catalog(&hub_cfg, &items).await {
        warn!(error = %err, "Enterprise built-in plugin catalog sync deferred (non-blocking)");
    } else {
        info!(
            count = items.len(),
            "Synced built-in plugin catalog metadata to Hub"
        );
    }
}

/// Flush pending outbound enterprise collaboration events (`82 enterprise_collab_events`).
pub async fn flush_enterprise_collab_outbox(
    pool: &PgPool,
    cfg: &EnterpriseSyncConfig,
    limit: i64,
) -> Result<usize, DbError> {
    let repo = Spec011CollabRepo::new(pool.clone());
    let pending = repo
        .list_pending_outbound_events(&cfg.enterprise_id, limit)
        .await?;
    if pending.is_empty() {
        return Ok(0);
    }

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut flushed = 0usize;
    for ev in pending {
        let path = match ev.event_type.as_str() {
            "handover.bot_register" => "/api/v1/internal/handovers/bots/register",
            "revocation.abort_ack" => "/api/v1/collab/revocations/abort-ack",
            _ => "/api/v1/collab/events",
        };
        let url = format!("{}{}", cfg.hub_url.trim_end_matches('/'), path);
        let mut req = client
            .post(&url)
            .header("x-botseat-enterprise-id", &cfg.enterprise_id)
            .header("idempotency-key", &ev.dedupe_key)
            .json(&ev.payload);
        if let Some(tok) = cfg.hub_instance_token.as_deref() {
            req = req.header("x-hub-internal-token", tok);
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                repo.mark_collab_event_processed(ev.id).await?;
                flushed += 1;
            }
            Ok(resp) => {
                let status = resp.status().as_u16();
                let backoff = 30 * (1i64 << ev.attempts.min(5));
                warn!(
                    event_id = %ev.id,
                    event_type = %ev.event_type,
                    status,
                    backoff_secs = backoff,
                    "Enterprise collab outbox delivery rejected by Hub; scheduling retry"
                );
                repo.mark_collab_event_retry(ev.id, &format!("HTTP {status}"), backoff)
                    .await?;
            }
            Err(err) => {
                let backoff = 30 * (1i64 << ev.attempts.min(5));
                warn!(
                    event_id = %ev.id,
                    event_type = %ev.event_type,
                    error = %err,
                    backoff_secs = backoff,
                    "Enterprise collab outbox delivery unreachable; scheduling retry"
                );
                repo.mark_collab_event_retry(ev.id, &err.to_string(), backoff)
                    .await?;
            }
        }
    }

    Ok(flushed)
}

/// Retry pending cleanup items recorded in `31 retired_agents` tombstones (`FP-080` Req 5.6).
pub async fn retry_retired_agent_cleanups(pool: &PgPool) -> Result<usize, DbError> {
    let repo = Spec011HandoverRepo::new(pool.clone());
    let due = repo.list_due_retired_cleanups(20).await?;
    let mut completed = 0usize;
    for rec in due {
        let _ = sqlx::query("DELETE FROM bot_run_leases WHERE bot_id = $1")
            .bind(rec.bot_id)
            .execute(pool)
            .await?;
        let _ = sqlx::query("DELETE FROM external_channel_mappings WHERE bot_id = $1")
            .bind(rec.bot_id)
            .execute(pool)
            .await?;
        let _ = sqlx::query(
            r#"
            DELETE FROM channel_members cm
            USING channels c
            WHERE cm.channel_id = c.id AND cm.bot_id = $1 AND c.kind != 'bot_dm'
            "#,
        )
        .bind(rec.bot_id)
        .execute(pool)
        .await?;

        repo.update_retired_cleanup_status(rec.bot_id, "completed", &json!([]), None, None)
            .await?;
        completed += 1;
    }
    Ok(completed)
}

/// Apply dynamic `policyState` and `mandatoryClientCapabilities` updates carried by a Hub
/// policy response or directive payload into `EnterpriseRuntimePolicy` (`P1-2`).
pub fn apply_runtime_policy_updates_from_value(
    runtime_policy: &EnterpriseRuntimePolicy,
    val: &Value,
) {
    if let Some(raw_state) = val
        .get("policyState")
        .or_else(|| val.get("spacePolicyState"))
        .and_then(Value::as_str)
        && let Ok(parsed) = raw_state.trim().parse::<SpacePolicyState>()
    {
        runtime_policy.set_policy_state(parsed);
    }

    if let Some(caps_arr) = val
        .get("mandatoryClientCapabilities")
        .or_else(|| val.get("requiredClientCapabilities"))
        .or_else(|| val.get("extraMandatoryClientCapabilities"))
        .and_then(Value::as_array)
    {
        let caps: Vec<String> = caps_arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        runtime_policy.merge_extra_mandatory_client_capabilities(&caps);
    }
}

/// Periodic fallback poll of Hub template/plugin/space policy directives (`FP-081`, `FP-082`, `P1-2`, `P1-6`).
///
/// Never silently swallows transport or 5xx errors: returns `Err(hub_unreachable)` and updates
/// `runtime_policy` failure counter (degrading `policyState` to `paused_unverified` upon reaching
/// `DIRECTIVE_POLL_DEGRADE_THRESHOLD`).
pub async fn poll_enterprise_policy_directives(
    pool: &PgPool,
    cfg: &EnterpriseSyncConfig,
    runtime_policy: Option<&EnterpriseRuntimePolicy>,
) -> Result<usize, DbError> {
    poll_enterprise_policy_directives_with_plugin_policy(pool, cfg, runtime_policy, None).await
}

/// Periodic fallback poll of Hub template/plugin/space policy directives that also invalidates
/// a shared `EnterprisePluginPolicyService` cache immediately upon plugin revocation directives.
pub async fn poll_enterprise_policy_directives_with_plugin_policy(
    pool: &PgPool,
    cfg: &EnterpriseSyncConfig,
    runtime_policy: Option<&EnterpriseRuntimePolicy>,
    plugin_policy: Option<&EnterprisePluginPolicyService>,
) -> Result<usize, DbError> {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let url = format!(
        "{}/api/v1/templates/directives",
        cfg.hub_url.trim_end_matches('/')
    );
    let mut req = client
        .get(&url)
        .header("x-botseat-enterprise-id", &cfg.enterprise_id);
    if let Some(tok) = cfg.hub_instance_token.as_deref() {
        req = req.header("x-hub-internal-token", tok);
    }

    let resp = match req.send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            let status = r.status().as_u16();
            if let Some(rp) = runtime_policy {
                let fails = rp.record_directive_poll_failure(DIRECTIVE_POLL_DEGRADE_THRESHOLD);
                warn!(
                    status,
                    consecutive_failures = fails,
                    policy_state = rp.policy_state().as_str(),
                    "Enterprise policy directive poll returned non-success HTTP status"
                );
            }
            return Err(DbError::Core(CoreError::unavailable(
                "hub_unreachable",
                format!("Enterprise policy directive poll failed with HTTP {status}"),
            )));
        }
        Err(err) => {
            if let Some(rp) = runtime_policy {
                let fails = rp.record_directive_poll_failure(DIRECTIVE_POLL_DEGRADE_THRESHOLD);
                warn!(
                    error = %err,
                    consecutive_failures = fails,
                    policy_state = rp.policy_state().as_str(),
                    "Enterprise policy directive poll unreachable"
                );
            }
            return Err(DbError::Core(CoreError::unavailable(
                "hub_unreachable",
                format!("Enterprise policy directive poll unreachable: {err}"),
            )));
        }
    };

    let val: Value = match resp.json().await {
        Ok(v) => v,
        Err(err) => {
            if let Some(rp) = runtime_policy {
                let fails = rp.record_directive_poll_failure(DIRECTIVE_POLL_DEGRADE_THRESHOLD);
                warn!(
                    error = %err,
                    consecutive_failures = fails,
                    policy_state = rp.policy_state().as_str(),
                    "Enterprise policy directive poll returned invalid JSON"
                );
            }
            return Err(DbError::Core(CoreError::unavailable(
                "hub_unreachable",
                format!("Malformed JSON from Hub directives endpoint: {err}"),
            )));
        }
    };

    if let Some(rp) = runtime_policy {
        rp.record_directive_poll_success();
        apply_runtime_policy_updates_from_value(rp, &val);
    }

    let directives: Vec<EnterprisePolicyDirective> = val
        .get("directives")
        .or_else(|| val.get("items"))
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    if directives.is_empty() {
        return Ok(0);
    }

    let assets_repo = Spec011AssetsRepo::new(pool.clone());
    let plugin_repo = Spec011PluginRepo::new(pool.clone());

    for unk in find_unknown_mandatory_policies(&directives) {
        let _ = assets_repo
            .apply_policy_status(
                &cfg.enterprise_id,
                unk.target_asset_key.as_deref(),
                unk.target_entity_type.as_deref(),
                unk.target_entity_id.as_deref(),
                "paused_by_policy",
                unk.policy_version.as_deref(),
                &format!("unknown_mandatory_policy:{}", unk.policy_type),
            )
            .await?;
    }

    for dir in &directives {
        if let Some(rp) = runtime_policy {
            apply_runtime_policy_updates_from_value(rp, &dir.payload);
            rp.apply_mandatory_directive(&dir.policy_type, &dir.payload);
        }
        let ptype = dir.policy_type.trim().to_ascii_lowercase();
        if matches!(
            ptype.as_str(),
            "app_plugin_policy_changed"
                | "tool_suspended"
                | "member_revoked"
                | "plugin_disabled"
                | "plugin_suspended"
        ) {
            if let Some(svc) = plugin_policy {
                svc.invalidate_all().await;
            }
            if let Some(ref pkey) = dir.plugin_key {
                let norm = botseat_core::enterprise::normalize_enterprise_plugin_key(pkey);
                let _ = plugin_repo
                    .revoke_connections_for_plugins(&[norm], &ptype)
                    .await?;
            }
        }

        let action = dir
            .action
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let target_status = match (ptype.as_str(), action.as_str()) {
            ("template_force_revoked", _)
            | ("template_revoked_force_stop", _)
            | (_, "pause_active")
            | (_, "pause_running")
            | (_, "block_new_import") => Some("paused_by_policy"),
            ("reauth_required", _) | (_, "require_reauth") => Some("paused_by_auth"),
            ("asset_suspended", _) | ("tool_suspended", _) | ("knowledge_suspended", _) => {
                Some("suspended_by_policy")
            }
            _ => None,
        };
        if let Some(new_status) = target_status {
            let _ = assets_repo
                .apply_policy_status(
                    &cfg.enterprise_id,
                    dir.target_asset_key.as_deref(),
                    dir.target_entity_type.as_deref(),
                    dir.target_entity_id.as_deref(),
                    new_status,
                    dir.policy_version.as_deref(),
                    &ptype,
                )
                .await?;
        }
    }

    Ok(directives.len())
}

/// Fail-closed 4-condition Hub preflight guard before executing a scheduled enterprise
/// routine or outcome derived from an enterprise template (`FP-081`).
///
/// - Zero-overhead `Ok(())` when the entity (and its bot) has no `TemplateProvenance`.
/// - Immediately blocks when local provenance is already `paused_by_policy` / `paused_by_auth` / `suspended_by_policy`.
/// - Calls Hub `POST /api/v1/templates/preflight-check` and verifies all 4 conditions:
///   (1) owner/project active, (2) plugins/assets approved, (3) template not force-revoked,
///   (4) policy version current. Fails closed if Hub is unreachable.
pub async fn check_scheduled_template_preflight(
    pool: &PgPool,
    cfg: &EnterpriseSyncConfig,
    entity_type: &str,
    entity_id: &str,
    bot_id: Option<Uuid>,
) -> Result<(), String> {
    let assets_repo = Spec011AssetsRepo::new(pool.clone());
    let mut provenance = assets_repo
        .get_by_entity(&cfg.enterprise_id, entity_type, entity_id)
        .await
        .map_err(|e| format!("provenance_lookup_failed:{e}"))?;
    if provenance.is_none()
        && entity_type == "routine"
        && let Some(bid) = bot_id
    {
        provenance = assets_repo
            .get_by_entity(&cfg.enterprise_id, "bot", &bid.to_string())
            .await
            .map_err(|e| format!("bot_provenance_lookup_failed:{e}"))?;
    }

    let Some(prov) = provenance else {
        return Ok(());
    };

    if matches!(
        prov.policy_status.as_str(),
        "paused_by_policy" | "paused_by_auth" | "suspended_by_policy"
    ) {
        return Err(format!("provenance_{}_requires_reauth", prov.policy_status));
    }

    let Some(token) = cfg.hub_instance_token.as_deref() else {
        return Err("hub_unreachable:missing_instance_token".to_owned());
    };

    let url = format!(
        "{}/api/v1/templates/preflight-check",
        cfg.hub_url.trim_end_matches('/')
    );
    let project_id = prov
        .metadata
        .get("chargebackProjectId")
        .or_else(|| prov.metadata.get("projectId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let required_plugins: Vec<String> = prov
        .metadata
        .get("approvedPlugins")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let owner_id = prov
        .metadata
        .get("ownerId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| cfg.owner_user_id.clone())
        .unwrap_or_else(|| prov.owner_user_id.clone());

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut req = client
        .post(&url)
        .header("x-hub-internal-token", token)
        .header("x-botseat-enterprise-id", &cfg.enterprise_id)
        .header("x-botseat-member-id", &owner_id);
    if let Some(inst) = cfg.instance_id.as_deref() {
        req = req.header("x-botseat-instance-id", inst);
    }

    let body = json!({
        "enterpriseId": cfg.enterprise_id,
        "memberId": owner_id,
        "templateId": prov.asset_key,
        "version": prov.asset_version,
        "triggerType": "scheduled",
        "localPolicyVersion": prov.policy_version,
        "projectId": project_id,
        "requiredPluginIds": required_plugins,
    });

    let resp = req
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("hub_unreachable:{e}"))?;
    if !resp.status().is_success() {
        return Err(format!("hub_unreachable:http_{}", resp.status().as_u16()));
    }
    let val: Value = resp
        .json()
        .await
        .map_err(|e| format!("hub_invalid_json:{e}"))?;

    let allowed = val.get("allowed").and_then(Value::as_bool).unwrap_or(false)
        && val.get("passed").and_then(Value::as_bool).unwrap_or(true)
        && val
            .get("ownerAndProjectAuthorized")
            .and_then(Value::as_bool)
            .unwrap_or(true)
        && val
            .get("pluginAndDataGrantsValid")
            .and_then(Value::as_bool)
            .unwrap_or(true)
        && val
            .get("templateNotForceRevoked")
            .and_then(Value::as_bool)
            .unwrap_or(true)
        && val
            .get("policyVersionCurrent")
            .and_then(Value::as_bool)
            .unwrap_or(true);

    if allowed {
        return Ok(());
    }

    let template_ok = val
        .get("templateNotForceRevoked")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let policy_ver_ok = val
        .get("policyVersionCurrent")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let next_status = if !template_ok || !policy_ver_ok {
        "paused_by_policy"
    } else {
        "paused_by_auth"
    };
    let reason = val
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("template_preflight_blocked")
        .to_owned();
    let latest_ver = val
        .get("latestMandatoryPolicyVersion")
        .or_else(|| val.get("policyVersion"))
        .and_then(Value::as_str);

    let _ = assets_repo
        .apply_policy_status(
            &cfg.enterprise_id,
            Some(&prov.asset_key),
            prov.entity_type.as_deref(),
            prov.entity_id.as_deref(),
            next_status,
            latest_ver,
            &reason,
        )
        .await;

    Err(reason)
}

/// Synchronize the member's unified CVAD/GPO `EffectivePolicySnapshot` from Hub
/// (`GET /api/v1/internal/instances/effective-policy`) using `If-None-Match` ETag caching.
///
/// - Never mutates local `system_settings(features)` (strict runtime overlay separation).
/// - On `304 Not Modified`, keeps the existing snapshot intact and returns `Ok(false)`.
/// - On `404 Not Found` (pre-Spec 017 Hub), degrades gracefully without error.
/// - On transient network errors, retains the last cached snapshot (Fail-Closed).
pub async fn sync_enterprise_effective_policy(
    cfg: &EnterpriseSyncConfig,
    runtime_policy: &EnterpriseRuntimePolicy,
) -> Result<bool, DbError> {
    let Some(token) = cfg.hub_instance_token.as_deref() else {
        return Ok(false);
    };
    let Some(member_id) = cfg.owner_user_id.as_deref() else {
        return Ok(false);
    };

    let url = format!(
        "{}/api/v1/internal/instances/effective-policy",
        cfg.hub_url.trim_end_matches('/')
    );
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut req = client
        .get(&url)
        .header("x-hub-internal-token", token)
        .header("x-botseat-enterprise-id", &cfg.enterprise_id)
        .header("x-botseat-member-id", member_id);
    if let Some(inst) = cfg.instance_id.as_deref() {
        req = req.header("x-botseat-instance-id", inst);
    }
    if let Some(etag) = runtime_policy.effective_policy_etag() {
        req = req.header(reqwest::header::IF_NONE_MATCH, etag);
    }

    let resp = req.send().await.map_err(|err| {
        DbError::Core(CoreError::unavailable(
            "policy_sync_unreachable",
            format!("Effective policy sync unreachable: {err}"),
        ))
    })?;

    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(false);
    }
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        // Older Hub without Spec 017 unified policy endpoint
        return Ok(false);
    }
    if !resp.status().is_success() {
        return Err(DbError::Core(CoreError::unavailable(
            "policy_sync_failed",
            format!(
                "Effective policy sync returned HTTP {}",
                resp.status().as_u16()
            ),
        )));
    }

    let etag = resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let snap: EffectivePolicySnapshot = resp.json().await.map_err(|err| {
        DbError::Core(CoreError::unavailable(
            "policy_sync_malformed",
            format!("Malformed EffectivePolicySnapshot JSON from Hub: {err}"),
        ))
    })?;
    let rev = snap.policy_revision;
    let final_etag = etag.or_else(|| {
        if snap.content_etag.is_empty() {
            None
        } else {
            Some(format!("\"{}\"", snap.content_etag))
        }
    });
    runtime_policy.set_effective_policy(snap, final_etag);
    info!(
        enterprise_id = %cfg.enterprise_id,
        policy_revision = rev,
        "Synchronized unified enterprise effective policy snapshot"
    );
    Ok(true)
}
