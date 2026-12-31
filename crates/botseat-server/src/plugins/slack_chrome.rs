//! One-click personal Slack connection via desktop host-bridge Chrome cookie extraction
//! (`FP-095` / Spec 013.1 + Spec 010.8) and unified expired-session state convergence.
//!
//! Security invariants:
//! - Stage 1 (`GET .../slack-chrome/discover`) enumerates ONLY Chrome profile names & Slack
//!   domains (`origins: []`) — zero cookie values leave the host.
//! - Stage 2 (`POST .../slack-chrome/connect`) strictly requires an approved, unconsumed
//!   `approval_requests(kind = 'host_action')` owned by the same user before requesting
//!   any cookie extraction from the host bridge.
//! - Extracted `d` cookie (`xoxd-`) and bootstrapped `xoxc-` tokens stay strictly in server
//!   memory, are encrypted into `plugin_connections.secrets_enc`, and NEVER appear in HTTP
//!   responses, approval payloads, `event_log`, or `supervisor.json`.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use botseat_core::PluginPolicyAction;
use botseat_core::enums::{ApprovalStatus, HostDeviceKind, PluginConnectionStatus};
use botseat_core::event_topics;
use botseat_core::host_bridge::{CookieApprovalResult, CookieOriginSelector};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{HostMachine, NewEvent, PluginConnection};
use botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY;
use botseat_db::{EventLogRepo, HostMachineGrantsRepo, Spec010PluginRepo};
use botseat_plugins::connectors::find_builtin_manifest;
use botseat_plugins::connectors::slack::{
    ResolvedSlackBootstrap, SlackApiClient, SlackApiError, SlackDiscoveredWorkspace,
    SlackWorkspaceInfo, SlackXoxcBootstrapOutcome, bootstrap_xoxc_from_xoxd,
    normalize_d_cookie_for_wire, normalize_slack_domain, validate_slack_credentials,
};
use botseat_plugins::host_gate::filter_bot_visible_tools;
use botseat_plugins::mcp_client::McpTransport;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::plugins::ensure_connection_owner;
use crate::state::AppState;

const SELECTION_TTL_SECS: i64 = 120;

/// Short-lived in-memory workspace selection state kept ONLY in RAM when a Chrome `d` cookie
/// matches multiple Slack workspaces, so the owner does not need to approve twice and raw
/// tokens are NEVER sent to the browser.
#[derive(Clone)]
pub struct PendingSlackWorkspaceSelection {
    pub connection_id: Uuid,
    pub owner_user_id: String,
    pub xoxd: Zeroizing<String>,
    pub candidates: Vec<ResolvedSlackBootstrap>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlackChromeDiscoverQuery {
    pub machine_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredSlackProfile {
    pub profile_dir: String,
    pub profile_name: String,
    pub origins: Vec<String>,
    pub workspace_domains: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlackChromeConnectRequest {
    #[serde(default)]
    pub machine_id: Option<Uuid>,
    #[serde(default)]
    pub profile_dir: Option<String>,
    #[serde(default)]
    pub workspace_domain: Option<String>,
    #[serde(default)]
    pub approval_id: Option<Uuid>,
    #[serde(default)]
    pub selection_token: Option<String>,
}

fn is_slack_origin(host: &str) -> bool {
    let norm = host.trim().trim_start_matches('.').to_ascii_lowercase();
    norm == "slack.com" || norm.ends_with(".slack.com")
}

fn is_slack_workspace_subdomain(host: &str) -> bool {
    let norm = host.trim().trim_start_matches('.').to_ascii_lowercase();
    norm.ends_with(".slack.com")
        && !matches!(
            norm.as_str(),
            "app.slack.com"
                | "api.slack.com"
                | "files.slack.com"
                | "edgeapi.slack.com"
                | "status.slack.com"
                | "a.slack.com"
        )
}

fn resolve_slack_api_base(conn: &PluginConnection) -> Option<String> {
    conn.config
        .get("slackApiBaseUrl")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("BOTSEAT_SLACK_API_BASE_URL")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
}

fn resolve_slack_web_base(conn: &PluginConnection) -> Option<String> {
    conn.config
        .get("slackWebBaseUrl")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("BOTSEAT_SLACK_WEB_BASE_URL")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
}

async fn resolve_owner_online_desktop(
    state: &AppState,
    owner_user_id: &str,
    requested_machine_id: Option<Uuid>,
) -> ApiResult<Option<HostMachine>> {
    let repo = HostMachineGrantsRepo::new(state.pool.clone());
    let online_set = state.host_bridge.relay.online_machine_ids().await;

    if let Some(mid) = requested_machine_id {
        let Some(m) = repo.get_host_machine_by_any_id(mid).await? else {
            return Ok(None);
        };
        if m.owner_user_id != owner_user_id {
            return Err(ApiError::forbidden(
                "machine_owner_forbidden",
                "Host machine belongs to another user",
            ));
        }
        let is_online = m.enabled
            && m.device_kind == HostDeviceKind::Desktop
            && online_set.contains(&m.machine_id);
        return Ok(if is_online { Some(m) } else { None });
    }

    let machines = repo.list_host_machines(owner_user_id).await?;
    Ok(machines.into_iter().find(|m| {
        m.enabled && m.device_kind == HostDeviceKind::Desktop && online_set.contains(&m.machine_id)
    }))
}

async fn assert_cookie_capability_allowed(
    state: &AppState,
    owner_user_id: &str,
    machine: &HostMachine,
) -> ApiResult<()> {
    // Spec 017: enforce `host_bridge.allow_cookie_import` & `host_bridge.cookie_allowed_domains`.
    state.enterprise_policy.check_host_bridge(
        state.config.is_enterprise(),
        botseat_core::enterprise::HostBridgeOp::ImportCookie {
            origin_host: Some("slack.com"),
        },
    )?;
    crate::host_bridge::grants::HostMachineGrantService::assert_authorized(
        &state.pool,
        state.config.is_enterprise(),
        machine,
        &crate::host_bridge::grants::GrantAuthRequest {
            owner_user_id,
            scope_type: None,
            scope_id: None,
            capability: Some("RequestCookieOriginApproval"),
            require_browser_egress: false,
            require_host_shell: false,
            require_file_transfer: false,
            enforce_grant: false,
        },
    )
    .await?;
    Ok(())
}

/// Atomically transition a `slack-stealth` connection to `needs_auth` with clear expired-session
/// diagnostics, stop its supervised connector process, and broadcast a status change event.
pub async fn mark_slack_connection_expired(
    state: &AppState,
    conn_id: Uuid,
    reason: &str,
) -> ApiResult<()> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let Some(conn) = repo.get_connection(conn_id).await? else {
        return Ok(());
    };
    let mut cfg = conn.config.clone();
    if !cfg.is_object() {
        cfg = json!({});
    }
    let safe_reason = botseat_plugins::redactor::redact_text(reason, &[]);
    cfg["sessionHealth"] = json!("expired");
    cfg["sessionExpiredReason"] = json!(safe_reason);
    cfg["sessionExpiredAt"] = json!(Utc::now().to_rfc3339());

    let friendly_err = format!(
        "Slack session expired ({safe_reason}). Reconnect using one-click Chrome import or paste updated xoxc/xoxd tokens."
    );
    let _ = state
        .connector_supervisor
        .stop(&conn_id.to_string(), SLACK_STEALTH_PLUGIN_KEY)
        .await;
    repo.update_connection_state(
        conn_id,
        PluginConnectionStatus::NeedsAuth,
        &cfg,
        None,
        Some(&friendly_err),
    )
    .await?;

    let mut tx = state.pool.begin().await?;
    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::PLUGIN_CONNECTION_DISCONNECTED.to_owned(),
            entity_id: Some(conn_id.to_string()),
            payload: json!({
                "connectionId": conn_id,
                "pluginKey": SLACK_STEALTH_PLUGIN_KEY,
                "status": "needs_auth",
                "reason": "session_expired",
                "errorCode": safe_reason,
            }),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();
    Ok(())
}

/// `GET /api/plugin-connections/{id}/slack-chrome/discover`
/// Stage 1: Enumerate Slack origins in the owner's online desktop Chrome without reading cookies.
pub async fn discover_slack_chrome(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Query(query): Query<SlackChromeDiscoverQuery>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    if conn.plugin_key != SLACK_STEALTH_PLUGIN_KEY {
        return Err(ApiError::bad_request(
            "invalid_plugin_key",
            "Chrome Slack import is only available for slack-stealth connections",
        ));
    }
    state.plugins.check_policy(
        &auth,
        Some(SLACK_STEALTH_PLUGIN_KEY),
        PluginPolicyAction::ConfigureConnection,
    )?;

    let Some(machine) =
        resolve_owner_online_desktop(&state, &auth.user_id, query.machine_id).await?
    else {
        return Ok(Json(json!({
            "available": false,
            "reason": "machine_disconnected",
            "message": "No online desktop computer connected. Connect BotSeat Desktop on this computer or paste Slack xoxc/xoxd tokens manually below.",
            "chromeInstalled": false,
            "slackProfiles": [],
        })));
    };
    assert_cookie_capability_allowed(&state, &auth.user_id, &machine).await?;

    let cap_payload = json!({
        "tool": "RequestCookieOriginApproval",
        "botId": "plugin:slack-stealth",
        "callId": format!("slack-discover-{}", new_uuid_v7().simple()),
        "machineId": machine.machine_id.to_string(),
        "arguments": { "origins": [] },
    });
    let relay_resp = crate::host_bridge::routes::forward_to_host_machine(
        &state,
        &machine,
        crate::host_bridge::RelayForwardRequest {
            method: "POST".to_owned(),
            path: "/v1/capabilities".to_owned(),
            headers: std::collections::HashMap::from([(
                "content-type".to_owned(),
                "application/json".to_owned(),
            )]),
            body: bytes::Bytes::from(serde_json::to_vec(&cap_payload).unwrap_or_default()),
            timeout: std::time::Duration::from_secs(20),
        },
    )
    .await?;

    if relay_resp.status >= 400 {
        return Ok(Json(json!({
            "available": false,
            "reason": "host_bridge_unavailable",
            "machineId": machine.machine_id,
            "machineLabel": machine.display_name,
            "chromeInstalled": false,
            "slackProfiles": [],
            "message": "Desktop host bridge could not inspect Chrome profiles. Use manual token paste below.",
        })));
    }

    let parsed_res: CookieApprovalResult = serde_json::from_slice(&relay_resp.body)
        .unwrap_or_else(|_| CookieApprovalResult::Listed { items: Vec::new() });

    let (chrome_installed, mut slack_profiles) = match parsed_res {
        CookieApprovalResult::Listed { items } => {
            let mut by_profile: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
            for item in items {
                if !is_slack_origin(&item.origin) {
                    continue;
                }
                let entry = by_profile
                    .entry(item.profile_id.clone())
                    .or_insert_with(|| (item.profile_display_name.clone(), BTreeSet::new()));
                entry.1.insert(item.origin.trim().to_ascii_lowercase());
            }
            let profiles: Vec<DiscoveredSlackProfile> = by_profile
                .into_iter()
                .map(|(profile_dir, (profile_name, origins_set))| {
                    let origins: Vec<String> = origins_set.into_iter().collect();
                    let workspace_domains: Vec<String> = origins
                        .iter()
                        .filter(|o| is_slack_workspace_subdomain(o))
                        .map(|o| o.trim_start_matches('.').to_owned())
                        .collect();
                    DiscoveredSlackProfile {
                        profile_dir,
                        profile_name,
                        origins,
                        workspace_domains,
                    }
                })
                .collect();
            (true, profiles)
        }
        CookieApprovalResult::Failed { message, .. } => {
            return Ok(Json(json!({
                "available": false,
                "reason": "chrome_unavailable",
                "machineId": machine.machine_id,
                "machineLabel": machine.display_name,
                "chromeInstalled": false,
                "slackProfiles": [],
                "message": message,
            })));
        }
        CookieApprovalResult::Collected { .. } => (true, Vec::new()),
    };
    slack_profiles.sort_by(|a, b| a.profile_dir.cmp(&b.profile_dir));

    Ok(Json(json!({
        "available": chrome_installed && !slack_profiles.is_empty(),
        "reason": if !chrome_installed {
            Value::String("chrome_not_installed".to_owned())
        } else if slack_profiles.is_empty() {
            Value::String("slack_not_signed_in".to_owned())
        } else {
            Value::Null
        },
        "machineId": machine.machine_id,
        "machineLabel": machine.display_name,
        "chromeInstalled": chrome_installed,
        "slackProfiles": slack_profiles,
    })))
}

/// `POST /api/plugin-connections/{id}/slack-chrome/connect`
/// Stage 2: Owner-approved Chrome cookie extraction -> in-memory `xoxd` -> `xoxc` bootstrap ->
/// `auth.test` verification -> encrypted `secrets_enc` persistence -> supervised connect.
pub async fn connect_slack_chrome(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<SlackChromeConnectRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    if conn.plugin_key != SLACK_STEALTH_PLUGIN_KEY {
        return Err(ApiError::bad_request(
            "invalid_plugin_key",
            "Chrome Slack import is only available for slack-stealth connections",
        ));
    }
    state.plugins.check_policy(
        &auth,
        Some(SLACK_STEALTH_PLUGIN_KEY),
        PluginPolicyAction::Connect,
    )?;

    // Fast path: completing a multi-workspace selection from the ephemeral in-memory RAM cache
    if let Some(sel_tok) = req
        .selection_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let pending = {
            let now = Utc::now();
            let mut map = state
                .plugins
                .slack_chrome_selections
                .lock()
                .expect("slack_chrome_selections");
            map.retain(|_, v| v.expires_at > now);
            map.remove(sel_tok)
        };
        let Some(sel) = pending else {
            return Err(ApiError::conflict(
                "slack_selection_expired",
                "Workspace selection expired. Click Connect with Chrome again.",
            ));
        };
        if sel.connection_id != id || sel.owner_user_id != auth.user_id {
            return Err(ApiError::forbidden(
                "slack_selection_forbidden",
                "Workspace selection does not belong to this connection",
            ));
        }
        let target_dom = req
            .workspace_domain
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiError::bad_request(
                    "workspace_domain_required",
                    "Select a Slack workspace to complete connection",
                )
            })?;
        let norm_target = normalize_slack_domain(target_dom);
        let chosen = sel
            .candidates
            .into_iter()
            .find(|c| {
                c.workspace.domain == norm_target
                    || c.workspace.team_id.eq_ignore_ascii_case(target_dom)
            })
            .ok_or_else(|| {
                ApiError::bad_request(
                    "workspace_not_found",
                    "Selected workspace was not found in the discovered session",
                )
            })?;
        return finalize_slack_chrome_connection(
            &state,
            &auth,
            &conn,
            chosen.xoxc.as_str(),
            sel.xoxd.as_str(),
            Some(&chosen.workspace),
        )
        .await;
    }

    let machine = resolve_owner_online_desktop(&state, &auth.user_id, req.machine_id)
        .await?
        .ok_or_else(|| {
            ApiError::conflict(
                "machine_disconnected",
                "No online desktop computer connected for Chrome cookie access. Connect BotSeat Desktop or paste tokens manually.",
            )
        })?;
    assert_cookie_capability_allowed(&state, &auth.user_id, &machine).await?;

    let req_profile_norm = req
        .profile_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let grants_repo = HostMachineGrantsRepo::new(state.pool.clone());

    // Strict owner approval gate via `approval_requests(kind = 'host_action')` (FP-095):
    // - Calling without `approvalId` NEVER auto-consumes a previously approved request.
    // - Approval is bound to exact (machineId, connectionId, capability, profileDir, origins).
    // - Stage 2 selectors are derived STRICTLY from the approved `request_payload` (never
    //   freshly re-enumerated Stage-1 origins) and are single-use.
    let Some(aid) = req.approval_id else {
        // Stage 1 pre-list (zero cookie values) to discover exact Slack origins for this profile.
        let mut requested_origins: Vec<String> = Vec::new();
        let stage1_payload = json!({
            "tool": "RequestCookieOriginApproval",
            "botId": "plugin:slack-stealth",
            "callId": format!("slack-prelist-{}", new_uuid_v7().simple()),
            "machineId": machine.machine_id.to_string(),
            "arguments": { "origins": [] },
        });
        if let Ok(list_resp) = crate::host_bridge::routes::forward_to_host_machine(
            &state,
            &machine,
            crate::host_bridge::RelayForwardRequest {
                method: "POST".to_owned(),
                path: "/v1/capabilities".to_owned(),
                headers: std::collections::HashMap::from([(
                    "content-type".to_owned(),
                    "application/json".to_owned(),
                )]),
                body: bytes::Bytes::from(serde_json::to_vec(&stage1_payload).unwrap_or_default()),
                timeout: std::time::Duration::from_secs(20),
            },
        )
        .await
            && list_resp.status < 400
            && let Ok(CookieApprovalResult::Listed { items }) =
                serde_json::from_slice::<CookieApprovalResult>(&list_resp.body)
        {
            let ws_filter = req
                .workspace_domain
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(normalize_slack_domain);
            for item in items {
                if !is_slack_origin(&item.origin) {
                    continue;
                }
                if let Some(ref want_prof) = req_profile_norm
                    && item.profile_id != *want_prof
                {
                    continue;
                }
                let norm = item.origin.trim().to_ascii_lowercase();
                if let Some(ref want_dom) = ws_filter {
                    let clean = norm.trim_start_matches('.');
                    if clean != "slack.com" && clean != want_dom.as_str() {
                        continue;
                    }
                }
                if !requested_origins.contains(&norm) {
                    requested_origins.push(norm);
                }
                if requested_origins.len() >= 16 {
                    break;
                }
            }
        }
        if requested_origins.is_empty() {
            requested_origins.push(".slack.com".to_owned());
        }

        // Never include any secret or cookie values in approval payloads!
        let payload = json!({
            "machineId": machine.machine_id,
            "connectionId": id,
            "pluginKey": SLACK_STEALTH_PLUGIN_KEY,
            "capability": "RequestCookieOriginApproval",
            "origins": requested_origins,
            "profileDir": req_profile_norm,
            "targetSummary": format!(
                "Read Chrome session cookies for Slack ({}) on {}",
                requested_origins.join(", "),
                machine.display_name
            ),
        });
        let created = grants_repo
            .insert_host_action_approval(
                &auth.user_id,
                None,
                None,
                None,
                &payload,
                Some(Utc::now() + Duration::minutes(10)),
            )
            .await?;
        crate::host_bridge::grants::HostMachineGrantService::record_audit_event(
            &state.pool,
            "host_action_approval.requested",
            Some(created.id.to_string()),
            payload,
        )
        .await;
        state.wakeup.notify();
        return Ok(Json(json!({
            "status": "approval_required",
            "approvalId": created.id,
            "machineId": machine.machine_id,
            "machineLabel": machine.display_name,
            "profileDir": req_profile_norm,
            "origins": requested_origins,
            "message": "Owner approval is required before reading Chrome Slack cookies. Approve and continue to import your Slack session.",
        })));
    };

    let appr = grants_repo
        .get_host_action_approval(aid, &auth.user_id)
        .await?
        .ok_or_else(|| {
            ApiError::not_found("approval_not_found", "Host action approval not found")
        })?;
    let approved_profile_dir = appr
        .request_payload
        .get("profileDir")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let approved_origins: Vec<String> = appr
        .request_payload
        .get("origins")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty() && is_slack_origin(s))
                .collect()
        })
        .unwrap_or_default();

    let same_machine = appr
        .request_payload
        .get("machineId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        == Some(machine.machine_id);
    let same_cap = appr
        .request_payload
        .get("capability")
        .and_then(Value::as_str)
        == Some("RequestCookieOriginApproval");
    let same_conn = appr
        .request_payload
        .get("connectionId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        == Some(id);
    let same_profile = approved_profile_dir == req_profile_norm;
    let domain_allowed = match req
        .workspace_domain
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(wd) => {
            let norm_wd = normalize_slack_domain(wd);
            approved_origins
                .iter()
                .any(|o| o.trim_start_matches('.') == norm_wd.as_str())
        }
        None => true,
    };

    if appr.owner_user_id != auth.user_id
        || !same_machine
        || !same_cap
        || !same_conn
        || !same_profile
        || approved_origins.is_empty()
        || !domain_allowed
    {
        return Err(ApiError::forbidden(
            "approval_mismatch",
            "Approval does not match this Slack connection, Chrome profile, or approved Slack origins",
        ));
    }
    if appr.status != ApprovalStatus::Approved {
        return Err(ApiError::conflict(
            "approval_not_approved",
            format!(
                "Approval is currently '{}' and cannot be used to read Chrome cookies",
                appr.status.as_str()
            ),
        ));
    }
    if appr.expires_at.is_some_and(|exp| exp <= Utc::now()) {
        return Err(ApiError::conflict(
            "approval_expired",
            "Host action approval has expired; request a new approval",
        ));
    }
    grants_repo
        .mark_host_action_approval_consumed(aid, &auth.user_id)
        .await?
        .ok_or_else(|| {
            ApiError::conflict(
                "approval_already_consumed",
                "Approval was already consumed; request a fresh approval",
            )
        })?;

    // Build Stage 2 cookie extraction selectors STRICTLY from the approved `request_payload`
    // (still filtered by `is_slack_origin`), never from freshly re-enumerated Stage-1 origins.
    let approved_selectors: Vec<CookieOriginSelector> = approved_origins
        .iter()
        .filter(|o| is_slack_origin(o))
        .take(16)
        .map(|origin| CookieOriginSelector::Qualified {
            origin: origin.clone(),
            profile_id: approved_profile_dir.clone(),
        })
        .collect();

    let cap_payload = json!({
        "tool": "RequestCookieOriginApproval",
        "botId": "plugin:slack-stealth",
        "callId": format!("slack-cookie-{}", new_uuid_v7().simple()),
        "machineId": machine.machine_id.to_string(),
        "arguments": { "origins": approved_selectors },
    });
    let relay_resp = crate::host_bridge::routes::forward_to_host_machine(
        &state,
        &machine,
        crate::host_bridge::RelayForwardRequest {
            method: "POST".to_owned(),
            path: "/v1/capabilities".to_owned(),
            headers: std::collections::HashMap::from([(
                "content-type".to_owned(),
                "application/json".to_owned(),
            )]),
            body: bytes::Bytes::from(serde_json::to_vec(&cap_payload).unwrap_or_default()),
            timeout: std::time::Duration::from_secs(30),
        },
    )
    .await?;

    if relay_resp.status >= 400 {
        return Err(ApiError::unavailable(
            "chrome_cookies_failed",
            "Desktop host bridge failed extracting Chrome Slack cookies. Ensure Chrome Keychain/DPAPI access is allowed or paste tokens manually.",
        ));
    }

    let cookie_result: CookieApprovalResult = serde_json::from_slice(&relay_resp.body)
        .map_err(|_| {
            ApiError::unavailable(
                "chrome_cookies_failed",
                "Desktop host bridge returned an unexpected cookie payload. Paste Slack tokens manually below.",
            )
        })?;
    let cookies = match cookie_result {
        CookieApprovalResult::Collected { cookies, .. } => cookies,
        CookieApprovalResult::Failed { message, .. } => {
            return Err(ApiError::unavailable("chrome_cookies_failed", message));
        }
        CookieApprovalResult::Listed { .. } => Vec::new(),
    };

    let mut discovered_domains: Vec<String> = Vec::new();
    let mut extracted_d_cookie: Option<Zeroizing<String>> = None;

    for ck in &cookies {
        if is_slack_workspace_subdomain(&ck.domain) {
            let norm = ck
                .domain
                .trim()
                .trim_start_matches('.')
                .to_ascii_lowercase();
            if !discovered_domains.contains(&norm) {
                discovered_domains.push(norm);
            }
        }
        if ck.name == "d"
            && is_slack_origin(&ck.domain)
            && let Ok(wire_d) = normalize_d_cookie_for_wire(&ck.value)
        {
            extracted_d_cookie = Some(Zeroizing::new(wire_d));
        }
    }

    let Some(xoxd) = extracted_d_cookie else {
        return Err(ApiError::bad_request(
            "chrome_slack_cookie_missing",
            "No valid Slack session cookie (d=xoxd-...) was found in Chrome. Sign in to Slack in Chrome first or paste xoxc/xoxd tokens manually below.",
        ));
    };

    let web_base_override = resolve_slack_web_base(&conn);
    match bootstrap_xoxc_from_xoxd(
        xoxd.as_str(),
        req.workspace_domain.as_deref(),
        &discovered_domains,
        web_base_override.as_deref(),
    )
    .await
    {
        Ok(SlackXoxcBootstrapOutcome::Resolved(resolved)) => {
            finalize_slack_chrome_connection(
                &state,
                &auth,
                &conn,
                resolved.xoxc.as_str(),
                xoxd.as_str(),
                Some(&resolved.workspace),
            )
            .await
        }
        Ok(SlackXoxcBootstrapOutcome::SelectWorkspace {
            workspaces,
            candidates,
        }) => {
            let selection_token = format!("slksel-{}", new_uuid_v7().simple());
            {
                let now = Utc::now();
                let mut map = state
                    .plugins
                    .slack_chrome_selections
                    .lock()
                    .expect("slack_chrome_selections");
                map.retain(|_, v| v.expires_at > now);
                map.insert(
                    selection_token.clone(),
                    PendingSlackWorkspaceSelection {
                        connection_id: id,
                        owner_user_id: auth.user_id.clone(),
                        xoxd,
                        candidates,
                        expires_at: now + Duration::seconds(SELECTION_TTL_SECS),
                    },
                );
            }
            // Active 120s expiry sweep so unused in-memory tokens are zeroized promptly even if
            // no follow-up selection request ever arrives.
            let plugins_state = std::sync::Arc::clone(&state.plugins);
            let sweep_tok = selection_token.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(SELECTION_TTL_SECS as u64)).await;
                if let Ok(mut map) = plugins_state.slack_chrome_selections.lock() {
                    map.remove(&sweep_tok);
                }
            });
            Ok(Json(json!({
                "status": "select_workspace",
                "selectionToken": selection_token,
                "workspaces": workspaces,
                "message": "Multiple Slack workspaces are signed in to Chrome. Choose the workspace to connect.",
            })))
        }
        Err(err) => Err(ApiError::from(err)),
    }
}

async fn finalize_slack_chrome_connection(
    state: &AppState,
    auth: &AuthContext,
    conn: &PluginConnection,
    xoxc: &str,
    xoxd: &str,
    discovered: Option<&SlackDiscoveredWorkspace>,
) -> ApiResult<Json<Value>> {
    let creds = validate_slack_credentials(xoxc, xoxd)?;
    let api_base = resolve_slack_api_base(conn);
    let client = SlackApiClient::new(creds.clone(), api_base)?;
    let workspace: SlackWorkspaceInfo = match client.auth_test().await {
        Ok(ws) => ws,
        Err(SlackApiError::SessionExpired { reason }) => {
            let _ = mark_slack_connection_expired(state, conn.id, &reason).await;
            return Err(ApiError::unauthorized(
                "slack_session_expired",
                format!(
                    "Chrome's Slack session appears expired ({reason}). Sign in to Slack in Chrome again or paste tokens manually."
                ),
            ));
        }
        Err(other) => return Err(ApiError::from(other.to_core_error())),
    };

    let repo = Spec010PluginRepo::new(state.pool.clone());
    let mut existing_secrets = repo
        .decrypt_connection_secrets(conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    if !existing_secrets.is_object() {
        existing_secrets = json!({});
    }
    if let Some(map) = existing_secrets.as_object_mut() {
        map.insert("SLACK_BROWSER_TOKEN".to_owned(), json!(creds.xoxc.as_str()));
        map.insert(
            "SLACK_SESSION_COOKIE".to_owned(),
            json!(creds.xoxd.as_str()),
        );
    }

    let mut cfg = conn.config.clone();
    if !cfg.is_object() {
        cfg = json!({});
    }
    let next_gen = cfg
        .get("runtime_generation")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        + 1;
    cfg["runtime_generation"] = json!(next_gen);
    cfg["persistentState"] = json!(true);
    cfg["authMethod"] = json!("chrome_bridge");
    cfg["sessionHealth"] = json!("valid");
    cfg["lastVerifiedAt"] = json!(Utc::now().to_rfc3339());
    cfg["teamId"] = json!(workspace.team_id);
    cfg["workspaceName"] = json!(workspace.team_name);
    cfg["userId"] = json!(workspace.user_id);
    cfg["userName"] = json!(workspace.user_name);
    if let Some(d) = discovered {
        cfg["workspaceDomain"] = json!(d.domain);
    }
    if let Some(obj) = cfg.as_object_mut() {
        obj.remove("sessionExpiredReason");
        obj.remove("sessionExpiredAt");
    }

    repo.set_connection_secrets(conn.id, &state.config.auth_secret, &existing_secrets)
        .await?;
    let updated_mid = repo
        .update_connection_state(
            conn.id,
            PluginConnectionStatus::Disconnected,
            &cfg,
            None,
            None,
        )
        .await?
        .unwrap_or_else(|| conn.clone());

    // Start supervised persistent connector & refresh Bot-visible tool snapshot.
    // Propagate list_tools() failure so a broken connector never falsely transitions to Ready.
    let manifest = find_builtin_manifest(SLACK_STEALTH_PLUGIN_KEY);
    let conn_def = manifest.as_ref().and_then(|m| m.connections.first());
    if let Some(transport) =
        crate::plugins::resolve_persistent_connector_transport(state, auth, &updated_mid, conn_def)
            .await?
    {
        let discovered_tools = transport
            .list_tools()
            .await
            .map_err(|e| ApiError::from(e.to_core_error()))?;
        let visible = filter_bot_visible_tools(conn_def, &discovered_tools);
        cfg["tool_snapshot"] = serde_json::to_value(&visible).unwrap_or_else(|_| json!([]));
    }

    let updated = repo
        .update_connection_state(conn.id, PluginConnectionStatus::Ready, &cfg, None, None)
        .await?
        .unwrap_or(updated_mid);

    let mut tx = state.pool.begin().await?;
    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::PLUGIN_CONNECTION_READY.to_owned(),
            entity_id: Some(conn.id.to_string()),
            payload: json!({
                "connectionId": conn.id,
                "pluginKey": SLACK_STEALTH_PLUGIN_KEY,
                "authMethod": "chrome_bridge",
                "teamId": workspace.team_id,
                "workspaceName": workspace.team_name,
            }),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();

    // ZERO secrets in HTTP response!
    let mut safe_meta: BTreeMap<&str, Value> = BTreeMap::new();
    safe_meta.insert("teamId", json!(workspace.team_id));
    safe_meta.insert("teamName", json!(workspace.team_name));
    safe_meta.insert("userId", json!(workspace.user_id));
    safe_meta.insert("userName", json!(workspace.user_name));

    Ok(Json(json!({
        "status": "ready",
        "connection": updated,
        "workspace": safe_meta,
    })))
}
