//! Connection status, configuration (zero plaintext secret echo), multi-account management,
//! DSH-WEB LAN pairing, external messaging bindings, notification subscriptions, and
//! host-gated / permission-gated idempotent tool invocation.

use std::collections::BTreeMap;
use std::time::Instant;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use botseat_core::PluginPolicyAction;
use botseat_core::enums::{
    ApprovalKind, ApprovalStatus, BotStatus, MessageSenderKind, MessageStatus,
    PluginConnectionStatus, PluginInvocationStatus, SpaceType,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    ApprovalRequest, ExternalMessagingBinding, NewEvent, PluginConnection, PluginInvocation,
};
use botseat_db::{EventLogRepo, Spec010PluginRepo};
use botseat_plugins::connectors::comm::EmailConnectorClient;
use botseat_plugins::connectors::dispatcher::dispatch_builtin_connector_tool;
use botseat_plugins::connectors::{
    NotificationChannelKind, build_notification_channel_request, deliver_outbound_notification,
    find_builtin_manifest, inject_observed_peers, native_connection_tools,
};
use botseat_plugins::external_messaging::validate_reminder_time;
use botseat_plugins::host_gate::{
    DiscoveredMcpTool, ToolInvocationContext, filter_bot_visible_tools,
};
use botseat_plugins::managed_catalog::{
    COMPOSIO_DEFAULT_API_BASE, COMPOSIO_PERSONAL_MCP_URL, ComposioConfig, ComposioConnector,
    ComposioMode, PIPEDREAM_DEFAULT_API_BASE, PIPEDREAM_DEFAULT_MCP_URL, PipedreamConfig,
    PipedreamConnector,
};
use botseat_plugins::manifest::{
    ConnectorAuth, ConnectorTransport, PluginConnectorDef, PluginManifest, sha256_hex_bytes,
};
use botseat_plugins::mcp_client::{
    DEFAULT_HTTP_MCP_TIMEOUT, HttpMcpClient, McpCallResult, McpTransport, StdioMcpClient,
    is_enterprise_whitelisted_persistent_connector, parse_mcp_call_json_content,
};
use botseat_plugins::notifications::{
    NotificationCategory, NotificationSubscriptionConfig, PluginNotificationDeliveryInput,
};
use botseat_plugins::openapi::{OpenApiAuthConfig, OpenApiParsedSpec};
use botseat_plugins::package_cache::{
    build_template_vars_with_defaults, resolve_stdio_connector_launch_with_manifest,
    substitute_template,
};
use botseat_plugins::permission_gate::ToolGateDecision;
use botseat_plugins::redactor::redact_text;
use botseat_plugins::url_guard::{validate_bitwarden_server_origin, validate_self_hosted_endpoint};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::plugins::drafts_and_bitwarden::resolve_owner_bot_dm_channel;
use crate::plugins::{
    canonical_json_string, connection_visible_to, ensure_connection_owner,
    load_owner_tool_catalog_state,
};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct BatchStatusQuery {
    pub id: Option<String>,
}

/// `GET /api/plugin-connections/status?id=uuid1,uuid2` (max 50 IDs)
pub async fn batch_connection_status(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<BatchStatusQuery>,
) -> ApiResult<Json<Value>> {
    let raw = query.id.unwrap_or_default();
    let ids: Vec<Uuid> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            Uuid::parse_str(s).map_err(|_| {
                ApiError::bad_request("invalid_connection_id", format!("Invalid UUID '{s}'"))
            })
        })
        .collect::<Result<_, _>>()?;
    if ids.len() > 50 {
        return Err(ApiError::bad_request(
            "too_many_connection_ids",
            "Maximum 50 connection IDs per status query",
        ));
    }
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conns = repo.list_connections_by_ids(&ids).await?;
    let configured_webhook_base =
        crate::settings::webhooks::resolve_configured_plugin_webhook_base_url(&state)
            .await
            .ok()
            .flatten();
    let statuses: Vec<Value> = conns
        .into_iter()
        .filter(|c| connection_visible_to(c, &auth))
        .map(|c| {
            let supports_work_webhook = c.plugin_key == "dsh-web";
            let webhook_path =
                supports_work_webhook.then(|| crate::plugins::dsh_pairing::work_webhook_path(c.id));
            let webhook_url = webhook_path.as_ref().and_then(|path| {
                configured_webhook_base
                    .as_deref()
                    .map(|base| format!("{}{}", base.trim_end_matches('/'), path))
            });
            let webhook_received_at = c
                .config
                .get("webhookReceivedAt")
                .and_then(Value::as_str)
                .map(str::to_owned);
            json!({
                "id": c.id,
                "pluginKey": c.plugin_key,
                "accountLabel": c.account_label,
                "status": c.status,
                "lastError": c.last_error,
                "deviceLinkState": c.device_link_state,
                "supportsWorkWebhook": supports_work_webhook,
                "webhookPath": webhook_path,
                "webhookUrl": webhook_url,
                "webhookReceivedAt": webhook_received_at,
            })
        })
        .collect();
    Ok(Json(json!({ "connections": statuses })))
}

/// `GET /api/plugin-connections/:id/configuration` (NEVER echoes plaintext secrets!)
pub async fn get_connection_configuration(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    let secrets = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    let secret_presence: BTreeMap<String, Value> = secrets
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(k, v)| {
                    let configured = match v {
                        Value::String(s) => !s.is_empty(),
                        Value::Object(o) => !o.is_empty(),
                        Value::Null => false,
                        _ => true,
                    };
                    (k.clone(), json!({ "configured": configured }))
                })
                .collect()
        })
        .unwrap_or_default();

    let configured_cb_mode =
        crate::plugins::oauth_and_device::configured_oauth_callback_mode(&conn.config);
    let resolved_cb_mode = crate::plugins::oauth_and_device::resolve_oauth_callback_mode(
        state.config.public_url.as_deref(),
        &conn.config,
    );
    let loopback_port =
        crate::plugins::oauth_and_device::configured_oauth_loopback_port(&conn.config);
    let server_callback_url = state
        .config
        .public_url
        .as_deref()
        .map(|u| format!("{}/api/v0/plugin-oauth/callback", u.trim_end_matches('/')));
    let conn_def = load_connector_def(&repo, &conn.plugin_key).await;
    let supports_work_webhook = conn.plugin_key == "dsh-web"
        || conn_def
            .as_ref()
            .and_then(|d| d.work_tracking.as_ref())
            .is_some_and(|w| w.webhook_supported);
    let webhook_path =
        supports_work_webhook.then(|| crate::plugins::dsh_pairing::work_webhook_path(conn.id));
    let configured_webhook_base = if supports_work_webhook {
        crate::settings::webhooks::resolve_configured_plugin_webhook_base_url(&state)
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let webhook_url = webhook_path.as_ref().and_then(|path| {
        configured_webhook_base
            .as_deref()
            .map(|base| format!("{}{}", base.trim_end_matches('/'), path))
    });
    let webhook_received_at = conn
        .config
        .get("webhookReceivedAt")
        .and_then(Value::as_str)
        .map(str::to_owned);

    Ok(Json(json!({
        "connectionId": conn.id,
        "pluginKey": conn.plugin_key,
        "accountLabel": conn.account_label,
        "status": conn.status,
        "values": conn.config.get("values").cloned().unwrap_or_else(|| json!({})),
        "secrets": secret_presence,
        "instructions": conn.config.get("instructions").cloned().unwrap_or(Value::Null),
        "oauthCallbackMode": configured_cb_mode,
        "resolvedOAuthCallbackMode": resolved_cb_mode.as_str(),
        "oauthLoopbackPort": loopback_port,
        "manualCallbackUrl": crate::plugins::oauth_and_device::MANUAL_OAUTH_REDIRECT,
        "callbackUrl": server_callback_url,
        "supportsWorkWebhook": supports_work_webhook,
        "webhookPath": webhook_path,
        "webhookUrl": webhook_url,
        "webhookReceivedAt": webhook_received_at,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretEdit {
    #[serde(alias = "action")]
    pub mode: String, // "keep" | "replace" | "clear"
    pub value: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigureConnectionRequest {
    #[serde(default)]
    pub values: BTreeMap<String, Value>,
    #[serde(default)]
    pub secrets: BTreeMap<String, SecretEdit>,
    #[serde(default)]
    pub account_label: Option<String>,
    #[serde(default)]
    pub oauth_callback_mode: Option<String>,
    #[serde(default)]
    pub oauth_loopback_port: Option<u16>,
}

/// `PUT /api/plugin-connections/:id/configuration` & `POST /api/plugin-connections/:id/configure`
pub async fn put_connection_configuration(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<ConfigureConnectionRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::ConfigureConnection,
    )?;

    if conn.plugin_key == "signal" {
        for key in req.values.keys() {
            if matches!(key.as_str(), "SIGNAL_CLI_PATH" | "JAVA_HOME") {
                return Err(ApiError::bad_request(
                    "signal_runtime_override_forbidden",
                    "SIGNAL_CLI_PATH and JAVA_HOME are operator-only host environment settings and cannot be configured via connection values.",
                ));
            }
        }
    }

    // Enforce strict URL rules per connector family
    if conn.plugin_key == "wechat"
        && let Some(raw_url) = req
            .values
            .get("WECHAT_ILINK_BASE_URL")
            .and_then(Value::as_str)
        && !raw_url.trim().is_empty()
        && !botseat_plugins::url_guard::is_loopback_http_url(raw_url)
    {
        botseat_plugins::url_guard::validate_wechat_ilink_url(raw_url)?;
    }
    if conn.plugin_key == "bitwarden"
        && let Some(raw_url) = req.values.get("BW_SERVER_URL").and_then(Value::as_str)
    {
        let allow_local_test = req
            .values
            .get("BW_ALLOW_LOCAL_TEST_HTTP")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        validate_bitwarden_url(raw_url, allow_local_test)?;
    }
    for url_key in [
        "WEBDAV_BASE_URL",
        "SIYUAN_BASE_URL",
        "HA_BASE_URL",
        "CODEXHOST_BASE_URL",
        "T3_CODE_BASE_URL",
        "MCP_URL",
        "mcpUrl",
        "GOTIFY_SERVER_URL",
        "NTFY_SERVER_URL",
        "BARK_SERVER_URL",
        "OP_CONNECT_HOST",
    ] {
        if let Some(raw_url) = req.values.get(url_key).and_then(Value::as_str)
            && !raw_url.trim().is_empty()
        {
            validate_self_hosted_endpoint(raw_url, true)?;
        }
    }

    let mut existing_secrets = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    if !existing_secrets.is_object() {
        existing_secrets = json!({});
    }
    let sec_map = existing_secrets.as_object_mut().unwrap();
    let slack_secret_replaced = req.secrets.iter().any(|(k, edit)| {
        edit.mode == "replace"
            && matches!(k.as_str(), "SLACK_BROWSER_TOKEN" | "SLACK_SESSION_COOKIE")
    });
    for (k, edit) in req.secrets {
        match edit.mode.as_str() {
            "replace" => {
                sec_map.insert(k, json!(edit.value.unwrap_or_default()));
            }
            "clear" => {
                sec_map.remove(&k);
            }
            _ => {}
        }
    }
    // Clear stale OAuth session tokens when configuration changes.
    sec_map.remove("oauth");

    let validated_cb_mode = match req.oauth_callback_mode.as_deref() {
        Some(raw) => {
            Some(crate::plugins::oauth_and_device::validate_oauth_callback_mode_setting(raw)?)
        }
        None => None,
    };
    let validated_loopback_port = match req.oauth_loopback_port {
        Some(port) => Some(crate::plugins::oauth_and_device::validate_oauth_loopback_port(port)?),
        None => None,
    };
    // Validate Slack personal session token formats on save (without echoing raw input),
    // with consistent trimming across both single-field and two-field saves and wire-form
    // normalization for `SLACK_SESSION_COOKIE`.
    if conn.plugin_key == botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY {
        let tok = sec_map
            .get("SLACK_BROWSER_TOKEN")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let ck = sec_map
            .get("SLACK_SESSION_COOKIE")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        if !tok.is_empty() && !ck.is_empty() {
            let creds = botseat_plugins::connectors::slack::validate_slack_credentials(&tok, &ck)?;
            sec_map.insert("SLACK_BROWSER_TOKEN".to_owned(), json!(creds.xoxc.as_str()));
            sec_map.insert(
                "SLACK_SESSION_COOKIE".to_owned(),
                json!(creds.xoxd.as_str()),
            );
        } else if !tok.is_empty() {
            if !tok.starts_with("xoxc-")
                || tok.len() <= 5
                || tok
                    .chars()
                    .any(|c| c.is_whitespace() || c == ';' || c.is_control())
            {
                return Err(ApiError::bad_request(
                    "invalid_slack_credentials",
                    "Enter a valid Slack browser token starting with xoxc- (no spaces or semicolons).",
                ));
            }
            sec_map.insert("SLACK_BROWSER_TOKEN".to_owned(), json!(tok));
        } else if !ck.is_empty() {
            let wire_ck = botseat_plugins::connectors::slack::normalize_d_cookie_for_wire(&ck)?;
            sec_map.insert("SLACK_SESSION_COOKIE".to_owned(), json!(wire_ck));
        }
    }

    let mut cfg = conn.config.clone();
    if !cfg.is_object() {
        cfg = json!({});
    }
    if conn.plugin_key == botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY
        && slack_secret_replaced
    {
        cfg["authMethod"] = json!("manual");
    }
    let identity_changed = crate::plugins::storage_service::storage_identity_config_changed(
        cfg.get("values"),
        &req.values,
    );
    cfg["values"] = serde_json::to_value(&req.values).unwrap_or_else(|_| json!({}));
    if let Some(mode) = validated_cb_mode {
        cfg["oauthCallbackMode"] = json!(mode);
    }
    if let Some(port) = validated_loopback_port {
        cfg["oauthLoopbackPort"] = json!(port);
    }
    let next_gen = cfg
        .get("runtime_generation")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        + 1;
    cfg["runtime_generation"] = json!(next_gen);

    // Stop any running supervised persistent connector so the next connect/invoke starts cleanly
    // with the updated settings (`WHATSAPP_READ_ONLY`, `WHATSAPP_MAX_MESSAGES`, etc.).
    // If runtime resolution fails, fall back to direct supervisor `stop` so no child is orphaned.
    let conn_def_cfg = load_connector_def(&repo, &conn.plugin_key).await;
    let is_persistent = botseat_plugins::mcp_client::build_persistent_connector_spec(
        conn.id,
        &conn.plugin_key,
        &conn.config,
        conn_def_cfg.as_ref(),
    )
    .is_some()
        || conn.config.get("persistentState").and_then(Value::as_bool) == Some(true);
    match crate::plugins::resolve_persistent_connector_transport(
        &state,
        &auth,
        &conn,
        conn_def_cfg.as_ref(),
    )
    .await
    {
        Ok(Some(transport)) => {
            let _ = transport.stop().await;
        }
        Ok(None) => {}
        Err(err) if is_persistent => {
            tracing::warn!(
                connection_id = %id,
                plugin_key = %conn.plugin_key,
                error = ?err,
                "Persistent connector resolution failed during configuration update; falling back to direct supervisor stop"
            );
            let _ = state
                .connector_supervisor
                .stop(&id.to_string(), &conn.plugin_key)
                .await;
        }
        Err(_) => {}
    }

    repo.set_connection_secrets(id, &state.config.auth_secret, &existing_secrets)
        .await?;
    repo.update_connection_state(id, PluginConnectionStatus::Disconnected, &cfg, None, None)
        .await?;
    state.plugins.purge_connection_leases(id);
    if repo
        .revoke_credential_approvals_for_connection(id, "connection_reconfigured")
        .await
        .unwrap_or(0)
        > 0
    {
        state.wakeup.notify();
    }
    if identity_changed {
        let _ = repo.clear_storage_bot_grants_for_connection(id).await?;
    }
    if let Some(label) = req.account_label {
        repo.rename_connection_account(id, &label).await?;
    }

    // Return masked configuration view (zero plaintext secrets)
    get_connection_configuration(State(state), Extension(auth), Path(id)).await
}

pub async fn post_configure_connection(
    state: State<AppState>,
    auth: Extension<AuthContext>,
    id: Path<Uuid>,
    req: Json<ConfigureConnectionRequest>,
) -> ApiResult<Json<Value>> {
    put_connection_configuration(state, auth, id, req).await
}

/// `POST /api/plugin-connections/:id/connect`
pub async fn connect_connection(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state
        .plugins
        .check_policy(&auth, Some(&conn.plugin_key), PluginPolicyAction::Connect)?;
    if botseat_plugins::connectors::plugin_category(&conn.plugin_key) == "storage" {
        state.enterprise_policy.check_storage(
            state.config.is_enterprise(),
            botseat_core::enterprise::StoragePolicyOp::Connect {
                connector_key: &conn.plugin_key,
            },
        )?;
    }

    let manifest = load_plugin_manifest(&repo, &conn.plugin_key).await;
    let conn_def = manifest
        .as_ref()
        .and_then(|m| m.connections.first())
        .cloned();
    let persistent_spec = botseat_plugins::mcp_client::build_persistent_connector_spec(
        conn.id,
        &conn.plugin_key,
        &conn.config,
        conn_def.as_ref(),
    );
    let is_enterprise_allowed_persistent = persistent_spec
        .as_ref()
        .is_some_and(|s| is_enterprise_whitelisted_persistent_connector(&s.plugin_key, &s.command));

    let is_external_stdio = persistent_spec.is_some()
        || conn
            .config
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(|c| !c.is_empty() && c != "botseat-connector")
        || (find_builtin_manifest(&conn.plugin_key).is_none()
            && conn_def
                .as_ref()
                .is_some_and(|d| d.transport == ConnectorTransport::Stdio));

    if auth.space_type == SpaceType::Enterprise
        && !is_enterprise_allowed_persistent
        && is_external_stdio
    {
        return Err(ApiError::forbidden(
            "enterprise_stdio_forbidden",
            "Enterprise space strictly forbids executing local stdio MCP subprocesses on the server",
        ));
    }

    let mut cfg = conn.config.clone();

    // Spec 010.5 (`FP-101`), Spec 010.7, & Spec 010.8: Route persistent stdio connectors
    // (WhatsApp, Signal, Slack) to the worker-hosted `PersistentConnectorSupervisor`
    // (zero `botseat-computer` dependency).
    if conn.plugin_key == botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY {
        let slack_secrets = repo
            .decrypt_connection_secrets(&conn, &state.config.auth_secret)
            .await
            .unwrap_or_else(|_| json!({}));
        let raw_xoxc = slack_secrets
            .get("SLACK_BROWSER_TOKEN")
            .and_then(Value::as_str)
            .unwrap_or("");
        let raw_xoxd = slack_secrets
            .get("SLACK_SESSION_COOKIE")
            .and_then(Value::as_str)
            .unwrap_or("");
        let creds =
            botseat_plugins::connectors::slack::validate_slack_credentials(raw_xoxc, raw_xoxd)?;
        let api_base = conn
            .config
            .get("slackApiBaseUrl")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::env::var("BOTSEAT_SLACK_API_BASE_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            });
        let client = botseat_plugins::connectors::slack::SlackApiClient::new(creds, api_base)?;
        match client.auth_test().await {
            Ok(ws) => {
                cfg["persistentState"] = json!(true);
                cfg["sessionHealth"] = json!("valid");
                cfg["lastVerifiedAt"] = json!(Utc::now().to_rfc3339());
                cfg["teamId"] = json!(ws.team_id);
                cfg["workspaceName"] = json!(ws.team_name);
                cfg["userId"] = json!(ws.user_id);
                cfg["userName"] = json!(ws.user_name);
                cfg["authMethod"] = json!("manual");
                if let Some(obj) = cfg.as_object_mut() {
                    obj.remove("sessionExpiredReason");
                    obj.remove("sessionExpiredAt");
                }
            }
            Err(botseat_plugins::connectors::slack::SlackApiError::SessionExpired { reason }) => {
                let _ = crate::plugins::slack_chrome::mark_slack_connection_expired(
                    &state, id, &reason,
                )
                .await;
                return Err(ApiError::unauthorized(
                    "slack_session_expired",
                    format!(
                        "Slack session expired ({reason}). Reconnect using one-click Chrome import or paste updated xoxc/xoxd tokens."
                    ),
                ));
            }
            Err(other) => return Err(ApiError::from(other.to_core_error())),
        }
    }

    let persistent_transport = match crate::plugins::resolve_persistent_connector_transport(
        &state,
        &auth,
        &conn,
        conn_def.as_ref(),
    )
    .await
    {
        Ok(t) => t,
        Err(err) => {
            let err_msg = match &err {
                ApiError::Core(c) => format!("{}: {}", c.code(), c.message()),
                ApiError::Custom { code, message, .. } => format!("{code}: {message}"),
                ApiError::RangeNotSatisfiable { .. } => "range_not_satisfiable".to_owned(),
            };
            let _ = repo
                .update_connection_state(
                    id,
                    PluginConnectionStatus::Error,
                    &cfg,
                    None,
                    Some(err_msg.as_str()),
                )
                .await;
            return Err(err);
        }
    };
    if let Some(transport) = persistent_transport {
        cfg["persistentState"] = json!(true);
        if let Some(ref dl_def) = conn_def.as_ref().and_then(|d| d.device_link.clone()) {
            let status_res = transport
                .call_tool(&dl_def.status_tool, json!({}))
                .await
                .map_err(|e| ApiError::from(e.to_core_error()))?;
            let mut st = botseat_plugins::mcp_client::parse_mcp_call_json_content(&status_res);
            let mut is_linked = st.get("linked").and_then(Value::as_bool) == Some(true);

            // If an already-linked account is still opening `.send.sock` right after reconnect,
            // give it a short grace window before falling back to `syncing` (NEVER call `start_tool`).
            if !is_linked
                && (st.get("recovering").and_then(Value::as_bool) == Some(true)
                    || st.get("phase").and_then(Value::as_str) == Some("syncing"))
            {
                for _ in 0..8 {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    if let Ok(retry_res) = transport.call_tool(&dl_def.status_tool, json!({})).await
                        && !retry_res.is_error
                    {
                        st = botseat_plugins::mcp_client::parse_mcp_call_json_content(&retry_res);
                        if st.get("linked").and_then(Value::as_bool) == Some(true) {
                            is_linked = true;
                            break;
                        }
                    }
                }
                if !is_linked {
                    let now = Utc::now();
                    let sid = st
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("dl-sync-{}", Uuid::new_v4().simple()));
                    let dl_state = json!({
                        "status": "syncing",
                        "sessionId": sid,
                        "challengeGeneration": 1,
                        "sessionExpiresAt": (now + Duration::seconds(600)).to_rfc3339(),
                        "expiresAt": (now + Duration::seconds(60)).to_rfc3339(),
                        "qrCodeDataUrl": Value::Null,
                        "instructions": Value::Null,
                    });
                    repo.update_connection_state(
                        id,
                        PluginConnectionStatus::NeedsAuth,
                        &cfg,
                        None,
                        None,
                    )
                    .await?;
                    let updated = repo
                        .update_device_link_state(
                            id,
                            Some(&dl_state),
                            Some(PluginConnectionStatus::NeedsAuth),
                        )
                        .await?
                        .unwrap_or(conn);
                    return Ok(Json(
                        json!({ "connection": updated, "deviceLink": dl_state }),
                    ));
                }
            }

            if !is_linked {
                let start_res = transport
                    .call_tool(&dl_def.start_tool, json!({}))
                    .await
                    .map_err(|e| ApiError::from(e.to_core_error()))?;
                if start_res.is_error {
                    // Fallback check: account may have finished syncing while `start_tool` ran.
                    if let Ok(recheck) = transport.call_tool(&dl_def.status_tool, json!({})).await
                        && !recheck.is_error
                    {
                        let r_st =
                            botseat_plugins::mcp_client::parse_mcp_call_json_content(&recheck);
                        if r_st.get("linked").and_then(Value::as_bool) == Some(true) {
                            is_linked = true;
                        }
                    }
                    if !is_linked {
                        let msg = start_res
                            .content
                            .as_array()
                            .and_then(|a| a.first())
                            .and_then(|i| i.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or("Failed to start device pairing");
                        return Err(ApiError::unavailable("plugin_device_link_failed", msg));
                    }
                }
                if !is_linked {
                    let sp = botseat_plugins::mcp_client::parse_mcp_call_json_content(&start_res);
                    let sid = sp
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("dl-{}", Uuid::new_v4().simple()));
                    if conn.plugin_key == "signal" {
                        match transport
                            .call_tool(&dl_def.finish_tool, json!({ "sessionId": sid }))
                            .await
                        {
                            Ok(res) if !res.is_error => {}
                            Ok(res) => {
                                let _ = transport
                                    .call_tool(&dl_def.cancel_tool, json!({ "sessionId": sid }))
                                    .await;
                                let msg = res
                                    .content
                                    .as_array()
                                    .and_then(|a| a.first())
                                    .and_then(|i| i.get("text"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("Failed to start awaiting Signal device approval");
                                return Err(ApiError::unavailable(
                                    "plugin_device_link_failed",
                                    msg,
                                ));
                            }
                            Err(err) => {
                                let _ = transport
                                    .call_tool(&dl_def.cancel_tool, json!({ "sessionId": sid }))
                                    .await;
                                return Err(ApiError::from(err.to_core_error()));
                            }
                        }
                    }
                    let now = Utc::now();
                    let dl_state = json!({
                        "status": "pending",
                        "sessionId": sid,
                        "challengeGeneration": sp.get("challengeGeneration").and_then(Value::as_u64).unwrap_or(1),
                        "sessionExpiresAt": sp.get("sessionExpiresAt").and_then(Value::as_i64).and_then(chrono::DateTime::from_timestamp_millis).map(|d| d.to_rfc3339()).unwrap_or_else(|| (now + Duration::seconds(600)).to_rfc3339()),
                        "expiresAt": sp.get("expiresAt").and_then(Value::as_i64).and_then(chrono::DateTime::from_timestamp_millis).map(|d| d.to_rfc3339()).unwrap_or_else(|| (now + Duration::seconds(60)).to_rfc3339()),
                        "qrCodeDataUrl": sp.get("qrCodeDataUrl").cloned().unwrap_or(Value::Null),
                        "instructions": conn_def.as_ref().and_then(|d| d.setup.as_ref()).and_then(|s| if s.instructions_i18n.is_empty() { s.instructions.clone() } else { None }),
                    });
                    repo.update_connection_state(
                        id,
                        PluginConnectionStatus::NeedsAuth,
                        &cfg,
                        None,
                        None,
                    )
                    .await?;
                    let updated = repo
                        .update_device_link_state(
                            id,
                            Some(&dl_state),
                            Some(PluginConnectionStatus::NeedsAuth),
                        )
                        .await?
                        .unwrap_or(conn);
                    return Ok(Json(
                        json!({ "connection": updated, "deviceLink": dl_state }),
                    ));
                }
            }
        }
        let discovered = transport
            .list_tools()
            .await
            .map_err(|e| ApiError::from(e.to_core_error()))?;
        let visible = filter_bot_visible_tools(conn_def.as_ref(), &discovered);
        cfg["tool_snapshot"] = serde_json::to_value(&visible).unwrap_or_else(|_| json!([]));
        let updated = repo
            .update_connection_state(id, PluginConnectionStatus::Ready, &cfg, None, None)
            .await?
            .unwrap_or(conn);
        let mut tx = state.pool.begin().await?;
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::PLUGIN_CONNECTION_READY.to_owned(),
                entity_id: Some(id.to_string()),
                payload: json!({"connectionId": id, "pluginKey": updated.plugin_key}),
            },
        )
        .await?;
        tx.commit().await?;
        state.wakeup.notify();
        return Ok(Json(json!({ "connection": updated })));
    }

    // Spec 017 (I6): Perform real root probe for built-in storage connections before marking Ready
    if crate::plugins::storage_service::resolve_effective_storage_def(&repo, &conn.plugin_key)
        .await
        .is_some()
        && conn
            .config
            .get("url")
            .or_else(|| conn.config.get("values").and_then(|v| v.get("MCP_URL")))
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
    {
        if let Err(err) = crate::plugins::storage_service::probe_storage_connection(
            &state,
            &conn,
            auth.space_type,
        )
        .await
        {
            let _ = repo
                .update_connection_state(
                    id,
                    PluginConnectionStatus::Error,
                    &cfg,
                    None,
                    Some("Storage connectivity probe failed"),
                )
                .await;
            return Err(err);
        }
    }
    let mut secrets = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));

    if let Some(ref def) = conn_def {
        let has_headers = secrets
            .get("headers")
            .and_then(Value::as_object)
            .is_some_and(|h| !h.is_empty());
        let has_token = resolve_bearer_token(&secrets).is_some();
        let effective_headers = build_http_mcp_headers_with_def(Some(def), &cfg, &secrets);
        let has_guided_headers = def.setup.as_ref().is_some_and(|setup| {
            setup.fields.iter().any(|f| {
                f.header_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_some_and(|hn| effective_headers.contains_key(hn))
            })
        });
        if def.auth == ConnectorAuth::Token && !has_token && !has_headers && !has_guided_headers {
            let msg = "Add a token or request headers first.";
            repo.update_connection_state(
                id,
                PluginConnectionStatus::NeedsAuth,
                &cfg,
                None,
                Some(msg),
            )
            .await?;
            return Err(ApiError::conflict("plugin_token_required", msg));
        }
        if def.auth == ConnectorAuth::Oauth && !has_token {
            let msg = "Complete OAuth authorization before connecting.";
            repo.update_connection_state(
                id,
                PluginConnectionStatus::NeedsAuth,
                &cfg,
                None,
                Some(msg),
            )
            .await?;
            return Err(ApiError::conflict("plugin_oauth_required", msg));
        }
    }

    // Spec 010.3: Probe real native IMAP login for built-in email connections (unless HTTP gateway test mode)
    if conn.plugin_key == "bitwarden" {
        let client =
            match crate::plugins::drafts_and_bitwarden::build_bitwarden_client_for_connection(
                &conn, &secrets,
            ) {
                Ok(c) => c,
                Err(err) => {
                    let _ = repo
                        .update_connection_state(
                            id,
                            PluginConnectionStatus::Error,
                            &cfg,
                            None,
                            Some("Bitwarden vault credentials are incomplete"),
                        )
                        .await;
                    return Err(err);
                }
            };
        match client.verify_connection().await {
            Ok(ver) => {
                if let Some(obj) = cfg.as_object_mut() {
                    obj.insert("lastLoginCount".to_owned(), json!(ver.login_count));
                    obj.insert("verifiedEmail".to_owned(), json!(ver.email));
                }
            }
            Err(err) => {
                let _ = repo
                    .update_connection_state(
                        id,
                        PluginConnectionStatus::Error,
                        &cfg,
                        None,
                        Some(err.message()),
                    )
                    .await;
                return Err(ApiError::from(err));
            }
        }
    }

    if conn.plugin_key == "1password" {
        let client =
            match crate::plugins::drafts_and_bitwarden::build_onepassword_client_for_connection(
                &conn, &secrets,
            ) {
                Ok(c) => c,
                Err(err) => {
                    let _ = repo
                        .update_connection_state(
                            id,
                            PluginConnectionStatus::Error,
                            &cfg,
                            None,
                            Some("1Password credentials are incomplete"),
                        )
                        .await;
                    return Err(err);
                }
            };
        match client.verify_connection().await {
            Ok(ver) => {
                if let Some(obj) = cfg.as_object_mut() {
                    obj.insert("lastLoginCount".to_owned(), json!(ver.login_count));
                    obj.insert("lastVaultCount".to_owned(), json!(ver.vault_count));
                    obj.insert("mode".to_owned(), json!(ver.mode));
                }
            }
            Err(err) => {
                let _ = repo
                    .update_connection_state(
                        id,
                        PluginConnectionStatus::Error,
                        &cfg,
                        None,
                        Some(err.message()),
                    )
                    .await;
                return Err(ApiError::from(err));
            }
        }
    }

    if conn.plugin_key == "email"
        && resolve_http_mcp_endpoint(&cfg, conn_def.as_ref(), manifest.as_ref(), &secrets).is_none()
        && !email_uses_http_gateway(&cfg)
    {
        let empty = json!({});
        let values = cfg.get("values").unwrap_or(&empty);
        if let Err(err) = dispatch_builtin_connector_tool(
            "email",
            "verify_connection",
            &json!({}),
            values,
            &secrets,
        )
        .await
        {
            let mut secret_vals: Vec<&str> = Vec::new();
            if let Some(pw) = secrets
                .get("EMAIL_PASSWORD")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                secret_vals.push(pw);
            }
            let safe_msg = redact_text(err.message(), &secret_vals);
            let _ = repo
                .update_connection_state(
                    id,
                    PluginConnectionStatus::Error,
                    &cfg,
                    None,
                    Some(&safe_msg),
                )
                .await;
            let safe_err = replace_core_error_message(err, safe_msg);
            return Err(ApiError::from(safe_err));
        }
    }

    // If HTTP MCP endpoint is configured (explicitly or via built-in manifest endpoint with credentials),
    // refresh expired OAuth tokens first, then run real initialize + tools/list probe.
    refresh_http_oauth_secrets_if_needed(&state, &conn, conn_def.as_ref(), &mut secrets).await;
    if let Some(endpoint) =
        resolve_http_mcp_endpoint(&cfg, conn_def.as_ref(), manifest.as_ref(), &secrets)
    {
        let headers = build_http_mcp_headers_with_def(conn_def.as_ref(), &cfg, &secrets);
        let probe_res: Result<Vec<DiscoveredMcpTool>, botseat_core::CoreError> = async {
            let client = HttpMcpClient::new(&endpoint, headers, DEFAULT_HTTP_MCP_TIMEOUT)
                .map_err(|e| e.to_core_error())?;
            client.initialize().await.map_err(|e| e.to_core_error())?;
            client.list_tools().await.map_err(|e| e.to_core_error())
        }
        .await;

        match probe_res {
            Ok(discovered) => {
                let visible = filter_bot_visible_tools(conn_def.as_ref(), &discovered);
                cfg["tool_snapshot"] = serde_json::to_value(&visible).unwrap_or_else(|_| json!([]));
            }
            Err(err) => {
                let raw_msg = err.message().to_owned();
                let owned_secrets = botseat_plugins::collect_secret_values(&secrets);
                let secret_vals: Vec<&str> = owned_secrets.iter().map(String::as_str).collect();
                let safe_msg = redact_text(&raw_msg, &secret_vals);
                let lower = safe_msg.to_ascii_lowercase();
                let is_auth_failure = conn_def
                    .as_ref()
                    .is_some_and(|d| d.auth != ConnectorAuth::None)
                    && (lower.contains("401")
                        || lower.contains("unauthoriz")
                        || lower.contains("invalid_token")
                        || lower.contains("invalid_grant"));
                let next_status = if is_auth_failure {
                    PluginConnectionStatus::NeedsAuth
                } else {
                    PluginConnectionStatus::Error
                };
                let _ = repo
                    .update_connection_state(id, next_status, &cfg, None, Some(&safe_msg))
                    .await;
                return Err(ApiError::from(err));
            }
        }
    } else if let Some(client) =
        build_stdio_mcp_client(&state, &repo, &conn, conn_def.as_ref(), &secrets).await?
    {
        // Spec 010.6: Probe ordinary / packaged stdio MCP servers on connect & persist tool_snapshot
        match client.list_tools().await {
            Ok(discovered) => {
                let visible = filter_bot_visible_tools(conn_def.as_ref(), &discovered);
                cfg["tool_snapshot"] = serde_json::to_value(&visible).unwrap_or_else(|_| json!([]));
            }
            Err(err) => {
                let core_err = err.to_core_error();
                let safe_msg = redact_text(core_err.message(), &[]);
                let _ = repo
                    .update_connection_state(
                        id,
                        PluginConnectionStatus::Error,
                        &cfg,
                        None,
                        Some(&safe_msg),
                    )
                    .await;
                return Err(ApiError::from(core_err));
            }
        }
    } else if let Some(ref def) = conn_def {
        let declared: Vec<DiscoveredMcpTool> = def
            .tools
            .iter()
            .map(|t| DiscoveredMcpTool {
                name: t.name.clone(),
                description: t.description.clone(),
                input_schema: t.input_schema.clone(),
                risk: Some(t.risk),
                annotations: Some(botseat_plugins::host_gate::McpToolAnnotations {
                    read_only_hint: t.read_only_hint,
                    ..Default::default()
                }),
                meta: if t.host_only {
                    Some(json!({"hostOnly": true}))
                } else {
                    None
                },
            })
            .collect();
        let visible = filter_bot_visible_tools(Some(def), &declared);
        cfg["tool_snapshot"] = serde_json::to_value(&visible).unwrap_or_else(|_| json!([]));
    }

    let updated = repo
        .update_connection_state(id, PluginConnectionStatus::Ready, &cfg, None, None)
        .await?
        .unwrap_or(conn);

    let mut tx = state.pool.begin().await?;
    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::PLUGIN_CONNECTION_READY.to_owned(),
            entity_id: Some(id.to_string()),
            payload: json!({"connectionId": id, "pluginKey": updated.plugin_key}),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();

    Ok(Json(json!({ "connection": updated })))
}

/// `POST /api/plugin-connections/:id/disconnect`
pub async fn disconnect_connection(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::Disconnect,
    )?;

    // Stop supervised persistent connector while PRESERVING private state (`Spec 010.5`).
    // If runtime resolution fails (e.g. musl host, invalid override, offline cache, enterprise
    // restriction), fall back to direct supervisor `stop` so no running child is left orphaned.
    let conn_def = load_connector_def(&repo, &conn.plugin_key).await;
    let is_persistent = botseat_plugins::mcp_client::build_persistent_connector_spec(
        conn.id,
        &conn.plugin_key,
        &conn.config,
        conn_def.as_ref(),
    )
    .is_some()
        || conn.config.get("persistentState").and_then(Value::as_bool) == Some(true);
    match crate::plugins::resolve_persistent_connector_transport(
        &state,
        &auth,
        &conn,
        conn_def.as_ref(),
    )
    .await
    {
        Ok(Some(transport)) => {
            let _ = transport.stop().await;
        }
        Ok(None) => {}
        Err(err) if is_persistent => {
            tracing::warn!(
                connection_id = %id,
                plugin_key = %conn.plugin_key,
                error = ?err,
                "Persistent connector resolution failed during disconnect; falling back to direct supervisor stop"
            );
            let _ = state
                .connector_supervisor
                .stop(&id.to_string(), &conn.plugin_key)
                .await;
        }
        Err(_) => {}
    }

    // Immediately cancel pending outbound notifications & revoke credential leases/approvals
    state.plugins.purge_connection_leases(id);
    let _ = repo
        .revoke_credential_approvals_for_connection(id, "connection_disconnected")
        .await;
    let cancelled = repo
        .cancel_pending_notifications_for_connection(id, "connection_disconnected")
        .await?;
    let updated = repo
        .update_connection_state(
            id,
            PluginConnectionStatus::Disconnected,
            &conn.config,
            None,
            None,
        )
        .await?
        .unwrap_or(conn);

    let mut tx = state.pool.begin().await?;
    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::PLUGIN_CONNECTION_DISCONNECTED.to_owned(),
            entity_id: Some(id.to_string()),
            payload: json!({"connectionId": id, "cancelledNotifications": cancelled}),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();

    Ok(Json(
        json!({ "connection": updated, "cancelledNotifications": cancelled }),
    ))
}

/// `POST /api/plugin-connections/:id/restart`
pub async fn restart_connection(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    let mut cfg = conn.config.clone();
    let next_gen = cfg
        .get("runtime_generation")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        + 1;
    cfg["runtime_generation"] = json!(next_gen);
    repo.update_connection_state(id, conn.status, &cfg, None, None)
        .await?;
    connect_connection(State(state), Extension(auth), Path(id)).await
}

/// `POST /api/plugin-connections/:id/test`
pub async fn test_connection(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let mut conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::TestConnection,
    )?;

    if conn.plugin_key == botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY {
        let slack_secrets = repo
            .decrypt_connection_secrets(&conn, &state.config.auth_secret)
            .await
            .unwrap_or_else(|_| json!({}));
        let raw_xoxc = slack_secrets
            .get("SLACK_BROWSER_TOKEN")
            .and_then(Value::as_str)
            .unwrap_or("");
        let raw_xoxd = slack_secrets
            .get("SLACK_SESSION_COOKIE")
            .and_then(Value::as_str)
            .unwrap_or("");
        let creds =
            botseat_plugins::connectors::slack::validate_slack_credentials(raw_xoxc, raw_xoxd)?;
        let api_base = conn
            .config
            .get("slackApiBaseUrl")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::env::var("BOTSEAT_SLACK_API_BASE_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            });
        let client = botseat_plugins::connectors::slack::SlackApiClient::new(creds, api_base)?;
        match client.auth_test().await {
            Ok(ws) => {
                if let Some(obj) = conn.config.as_object_mut() {
                    obj.insert("teamId".to_owned(), json!(ws.team_id));
                    obj.insert("workspaceName".to_owned(), json!(ws.team_name));
                    obj.insert("userId".to_owned(), json!(ws.user_id));
                    obj.insert("userName".to_owned(), json!(ws.user_name));
                    obj.insert("sessionHealth".to_owned(), json!("valid"));
                    obj.insert("lastVerifiedAt".to_owned(), json!(Utc::now().to_rfc3339()));
                    obj.remove("sessionExpiredReason");
                    obj.remove("sessionExpiredAt");
                }
                let _ = repo
                    .update_connection_state(
                        id,
                        PluginConnectionStatus::Ready,
                        &conn.config,
                        None,
                        None,
                    )
                    .await;
            }
            Err(botseat_plugins::connectors::slack::SlackApiError::SessionExpired { reason }) => {
                let _ = crate::plugins::slack_chrome::mark_slack_connection_expired(
                    &state, id, &reason,
                )
                .await;
                return Err(ApiError::unauthorized(
                    "slack_session_expired",
                    format!(
                        "Slack session expired ({reason}). Reconnect using one-click Chrome import or paste updated xoxc/xoxd tokens."
                    ),
                ));
            }
            Err(other) => {
                let err_core = other.to_core_error();
                let _ = repo
                    .update_connection_state(
                        id,
                        PluginConnectionStatus::Error,
                        &conn.config,
                        None,
                        Some(err_core.message()),
                    )
                    .await;
                return Err(ApiError::from(err_core));
            }
        }
    }

    if conn.plugin_key == "bitwarden" {
        let raw_url = conn
            .config
            .get("values")
            .and_then(|v| v.get("BW_SERVER_URL"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ApiError::bad_request("invalid_bitwarden_server_url", "BW_SERVER_URL is required")
            })?;
        let allow_local_test = conn
            .config
            .get("values")
            .and_then(|v| v.get("BW_ALLOW_LOCAL_TEST_HTTP"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        validate_bitwarden_url(raw_url, allow_local_test)?;
        let bw_secrets = repo
            .decrypt_connection_secrets(&conn, &state.config.auth_secret)
            .await
            .unwrap_or_else(|_| json!({}));
        let client =
            match crate::plugins::drafts_and_bitwarden::build_bitwarden_client_for_connection(
                &conn,
                &bw_secrets,
            ) {
                Ok(c) => c,
                Err(err) => {
                    let _ = repo
                        .update_connection_state(
                            id,
                            PluginConnectionStatus::Error,
                            &conn.config,
                            None,
                            Some("Bitwarden vault credentials are incomplete"),
                        )
                        .await;
                    return Err(err);
                }
            };
        match client.verify_connection().await {
            Ok(ver) => {
                if let Some(obj) = conn.config.as_object_mut() {
                    obj.insert("lastLoginCount".to_owned(), json!(ver.login_count));
                    obj.insert("verifiedEmail".to_owned(), json!(ver.email));
                }
                let _ = repo
                    .update_connection_state(
                        id,
                        PluginConnectionStatus::Ready,
                        &conn.config,
                        None,
                        None,
                    )
                    .await;
            }
            Err(err) => {
                let _ = repo
                    .update_connection_state(
                        id,
                        PluginConnectionStatus::Error,
                        &conn.config,
                        None,
                        Some(err.message()),
                    )
                    .await;
                return Err(ApiError::from(err));
            }
        }
    }

    if conn.plugin_key == "1password" {
        let op_secrets = repo
            .decrypt_connection_secrets(&conn, &state.config.auth_secret)
            .await
            .unwrap_or_else(|_| json!({}));
        let client =
            match crate::plugins::drafts_and_bitwarden::build_onepassword_client_for_connection(
                &conn,
                &op_secrets,
            ) {
                Ok(c) => c,
                Err(err) => {
                    let _ = repo
                        .update_connection_state(
                            id,
                            PluginConnectionStatus::Error,
                            &conn.config,
                            None,
                            Some("1Password credentials are incomplete"),
                        )
                        .await;
                    return Err(err);
                }
            };
        match client.verify_connection().await {
            Ok(ver) => {
                if let Some(obj) = conn.config.as_object_mut() {
                    obj.insert("lastLoginCount".to_owned(), json!(ver.login_count));
                    obj.insert("lastVaultCount".to_owned(), json!(ver.vault_count));
                    obj.insert("mode".to_owned(), json!(ver.mode));
                }
                let _ = repo
                    .update_connection_state(
                        id,
                        PluginConnectionStatus::Ready,
                        &conn.config,
                        None,
                        None,
                    )
                    .await;
            }
            Err(err) => {
                let _ = repo
                    .update_connection_state(
                        id,
                        PluginConnectionStatus::Error,
                        &conn.config,
                        None,
                        Some(err.message()),
                    )
                    .await;
                return Err(ApiError::from(err));
            }
        }
    }

    if conn.plugin_key == crate::spec005::external_calendar::GOOGLE_CALENDAR_PLUGIN_KEY
        && let Err(err) =
            crate::spec005::external_calendar::probe_connection(&state, &conn, auth.space_type)
                .await
    {
        let _ = repo
            .update_connection_state(
                id,
                PluginConnectionStatus::Error,
                &conn.config,
                None,
                Some("Google Calendar connectivity test failed"),
            )
            .await;
        return Err(err);
    }

    if crate::plugins::storage_service::resolve_effective_storage_def(&repo, &conn.plugin_key)
        .await
        .is_some()
        && conn
            .config
            .get("url")
            .or_else(|| conn.config.get("values").and_then(|v| v.get("MCP_URL")))
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty())
    {
        if let Err(err) = crate::plugins::storage_service::probe_storage_connection(
            &state,
            &conn,
            auth.space_type,
        )
        .await
        {
            let _ = repo
                .update_connection_state(
                    id,
                    PluginConnectionStatus::Error,
                    &conn.config,
                    None,
                    Some("Storage connectivity test failed"),
                )
                .await;
            return Err(err);
        }
    }

    let manifest = load_plugin_manifest(&repo, &conn.plugin_key).await;
    let conn_def = manifest
        .as_ref()
        .and_then(|m| m.connections.first())
        .cloned();
    let mut secrets = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    if conn.plugin_key == "email"
        && resolve_http_mcp_endpoint(&conn.config, conn_def.as_ref(), manifest.as_ref(), &secrets)
            .is_none()
        && !email_uses_http_gateway(&conn.config)
    {
        let empty = json!({});
        let values = conn.config.get("values").unwrap_or(&empty);
        if let Err(err) = dispatch_builtin_connector_tool(
            "email",
            "verify_connection",
            &json!({}),
            values,
            &secrets,
        )
        .await
        {
            let mut secret_vals: Vec<&str> = Vec::new();
            if let Some(pw) = secrets
                .get("EMAIL_PASSWORD")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                secret_vals.push(pw);
            }
            let safe_msg = redact_text(err.message(), &secret_vals);
            let _ = repo
                .update_connection_state(
                    id,
                    PluginConnectionStatus::Error,
                    &conn.config,
                    None,
                    Some(&safe_msg),
                )
                .await;
            let safe_err = replace_core_error_message(err, safe_msg);
            return Err(ApiError::from(safe_err));
        }
    }

    if let Some(transport) = crate::plugins::resolve_persistent_connector_transport(
        &state,
        &auth,
        &conn,
        conn_def.as_ref(),
    )
    .await?
    {
        if let Some(ref dl_def) = conn_def.as_ref().and_then(|d| d.device_link.clone()) {
            let status_res = transport
                .call_tool(&dl_def.status_tool, json!({}))
                .await
                .map_err(|e| ApiError::from(e.to_core_error()))?;
            let st = botseat_plugins::mcp_client::parse_mcp_call_json_content(&status_res);
            if st.get("linked").and_then(Value::as_bool) != Some(true) {
                let msg = if st.get("phase").and_then(Value::as_str) == Some("syncing")
                    || st.get("recovering").and_then(Value::as_bool) == Some(true)
                {
                    "This account is still syncing initial session state; please wait a moment and try again."
                } else {
                    "This account is not linked yet. Complete QR device pairing first."
                };
                return Ok(Json(json!({
                    "ok": false,
                    "message": msg,
                    "connection": conn,
                })));
            }
        } else if let Err(err) = transport.list_tools().await {
            let core_err = err.to_core_error();
            let _ = repo
                .update_connection_state(
                    id,
                    PluginConnectionStatus::Error,
                    &conn.config,
                    None,
                    Some(core_err.message()),
                )
                .await;
            return Err(ApiError::from(core_err));
        }
    } else if {
        refresh_http_oauth_secrets_if_needed(&state, &conn, conn_def.as_ref(), &mut secrets).await;
        true
    } && let Some(endpoint) =
        resolve_http_mcp_endpoint(&conn.config, conn_def.as_ref(), manifest.as_ref(), &secrets)
    {
        let headers = build_http_mcp_headers_with_def(conn_def.as_ref(), &conn.config, &secrets);
        let client = HttpMcpClient::new(&endpoint, headers, DEFAULT_HTTP_MCP_TIMEOUT)
            .map_err(|e| ApiError::from(e.to_core_error()))?;
        if let Err(e) = client.initialize().await {
            let core_err = e.to_core_error();
            let owned_secrets = botseat_plugins::collect_secret_values(&secrets);
            let secret_vals: Vec<&str> = owned_secrets.iter().map(String::as_str).collect();
            let safe_msg = redact_text(core_err.message(), &secret_vals);
            let _ = repo
                .update_connection_state(
                    id,
                    PluginConnectionStatus::Error,
                    &conn.config,
                    None,
                    Some(&safe_msg),
                )
                .await;
            return Err(ApiError::from(core_err));
        }
    } else {
        let is_external_stdio = conn
            .config
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(|c| !c.is_empty() && c != "botseat-connector")
            || (find_builtin_manifest(&conn.plugin_key).is_none()
                && conn_def
                    .as_ref()
                    .is_some_and(|d| d.transport == ConnectorTransport::Stdio));
        if auth.space_type == SpaceType::Enterprise && is_external_stdio {
            return Err(ApiError::forbidden(
                "enterprise_stdio_forbidden",
                "Enterprise space strictly forbids executing local stdio MCP subprocesses on the server",
            ));
        }
        if let Some(client) =
            build_stdio_mcp_client(&state, &repo, &conn, conn_def.as_ref(), &secrets).await?
            && let Err(e) = client.initialize().await
        {
            let core_err = e.to_core_error();
            let secret_vals = collect_secret_values(&secrets);
            let safe_msg = redact_text(core_err.message(), &secret_vals);
            let _ = repo
                .update_connection_state(
                    id,
                    PluginConnectionStatus::Error,
                    &conn.config,
                    None,
                    Some(&safe_msg),
                )
                .await;
            return Err(ApiError::from(core_err));
        }
    }

    let updated = repo
        .update_connection_state(id, PluginConnectionStatus::Ready, &conn.config, None, None)
        .await?
        .unwrap_or(conn);
    Ok(Json(json!({ "ok": true, "connection": updated })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountLabelRequest {
    pub account_label: String,
}

/// `POST /api/plugin-connections/:id/accounts` (clone additional account under same plugin)
pub async fn create_connection_account(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<AccountLabelRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let base = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&base, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&base.plugin_key),
        PluginPolicyAction::ConfigureConnection,
    )?;
    let now = Utc::now();
    let created = PluginConnection {
        id: new_uuid_v7(),
        plugin_key: base.plugin_key,
        account_label: req.account_label,
        status: PluginConnectionStatus::Disconnected,
        config: json!({
            "ownerUserId": auth.user_id,
            "values": {},
            "tool_snapshot": [],
            "runtime_generation": 1,
        }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    };
    repo.insert_connection(&created).await?;
    Ok((StatusCode::CREATED, Json(json!({ "connection": created }))))
}

/// `PATCH /api/plugin-connections/:id/account`
pub async fn rename_connection_account(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<AccountLabelRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let existing = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&existing, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&existing.plugin_key),
        PluginPolicyAction::ConfigureConnection,
    )?;
    let updated = repo
        .rename_connection_account(id, &req.account_label)
        .await?
        .unwrap_or(existing);
    Ok(Json(json!({ "connection": updated })))
}

/// `DELETE /api/plugin-connections/:id/account`
pub async fn delete_connection_account(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let existing = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&existing, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&existing.plugin_key),
        PluginPolicyAction::Disconnect,
    )?;
    // Spec 010.5 (`FP-101`): For persistent supervised connectors, stop the process and
    // permanently delete its private per-account state directory before removing the DB row.
    // Even if runtime resolution fails (musl host, offline, corrupt cache, enterprise restriction),
    // fall back to direct supervisor `remove_state` so private keys/state are never orphaned.
    let conn_def = load_connector_def(&repo, &existing.plugin_key).await;
    let is_persistent = botseat_plugins::mcp_client::build_persistent_connector_spec(
        existing.id,
        &existing.plugin_key,
        &existing.config,
        conn_def.as_ref(),
    )
    .is_some()
        || existing
            .config
            .get("persistentState")
            .and_then(Value::as_bool)
            == Some(true);
    match crate::plugins::resolve_persistent_connector_transport(
        &state,
        &auth,
        &existing,
        conn_def.as_ref(),
    )
    .await
    {
        Ok(Some(transport)) => {
            let remove_tool = conn_def
                .as_ref()
                .and_then(|d| d.device_link.as_ref())
                .map(|dl| dl.remove_tool.as_str());
            if let Err(err) = transport.remove_state(remove_tool).await {
                tracing::warn!(
                    connection_id = %id,
                    plugin_key = %existing.plugin_key,
                    error = ?err,
                    "Failed removing persistent connector private state during account deletion"
                );
            }
        }
        Ok(None) => {}
        Err(err) if is_persistent => {
            tracing::warn!(
                connection_id = %id,
                plugin_key = %existing.plugin_key,
                error = ?err,
                "Persistent connector resolution failed during account deletion; falling back to direct supervisor state wipe"
            );
            if let Err(rm_err) = state
                .connector_supervisor
                .remove_state(&id.to_string(), &existing.plugin_key, None, None)
                .await
            {
                tracing::warn!(
                    connection_id = %id,
                    plugin_key = %existing.plugin_key,
                    error = ?rm_err,
                    "Fallback supervisor state wipe failed during account deletion"
                );
            }
        }
        Err(_) => {}
    }
    state.plugins.purge_connection_leases(id);
    if let Err(err) = repo
        .revoke_credential_approvals_for_connection(id, "connection_deleted")
        .await
    {
        tracing::warn!(connection_id = %id, error = %err, "Failed revoking credential approvals during connection deletion");
    }
    if let Err(err) = repo
        .cancel_pending_notifications_for_connection(id, "connection_deleted")
        .await
    {
        tracing::warn!(connection_id = %id, error = %err, "Failed cancelling pending notifications during connection deletion");
    }
    repo.delete_connection(id).await?;
    state.wakeup.notify();
    Ok(Json(json!({ "deleted": true })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstructionsRequest {
    pub instructions: Option<String>,
}

/// `PATCH /api/plugin-connections/:id/instructions`
pub async fn patch_connection_instructions(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<InstructionsRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::ConfigureConnection,
    )?;
    let mut cfg = conn.config.clone();
    cfg["instructions"] = json!(req.instructions);
    let updated = repo
        .update_connection_state(id, conn.status, &cfg, None, conn.last_error.as_deref())
        .await?
        .unwrap_or(conn);
    Ok(Json(json!({ "connection": updated })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvokeToolRequest {
    pub call_id: String,
    pub tool_name: String,
    #[serde(default)]
    pub arguments: Value,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    #[serde(default)]
    pub research_readonly: bool,
}

/// `POST /api/plugin-connections/:id/invoke`
/// Enforces:
/// 1. Connection owner isolation (`403 connection_owner_forbidden`)
/// 2. `EnterprisePluginPolicyHook` + Enterprise strict prohibition on server-side `stdio` execution
/// 3. `HostOnlyToolSet` isolation (`403 plugin_host_tool_unsupported` / `404 plugin_tool_not_found`)
/// 4. `research_readonly` filter (`403 readonly_mcp_tool_required`)
/// 5. Tiered Read=`Allow` / Write=`Ask` server-side atomic approval (`approval_requests` `approved -> consumed`)
/// 6. Idempotent `call_id` (`409 plugin_call_conflict` if reused for a different tool)
/// 7. Real dispatch to persisted OpenAPI 3.x, Remote HTTP MCP, isolated Stdio MCP, or built-in connector protocol clients
pub async fn invoke_plugin_tool(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<InvokeToolRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    if conn.status != PluginConnectionStatus::Ready {
        return Err(ApiError::conflict(
            "plugin_connection_not_ready",
            format!(
                "Connection '{}' is not ready (status: {})",
                conn.account_label, conn.status
            ),
        ));
    }

    // Spec 017: Storage connections & legacy `webdav_*` tool names MUST route through the unified
    // default-deny StorageExecutionService with authoritative bot/run context checks.
    if crate::plugins::storage_service::is_storage_invocation(
        &repo,
        &conn.plugin_key,
        &req.tool_name,
    )
    .await
    {
        let out = crate::plugins::storage_service::execute_bot_storage_tool(
            &state,
            crate::plugins::storage_service::BotStorageToolCall {
                auth_user_id: &auth.user_id,
                space_type: auth.space_type,
                enterprise_id: auth.enterprise_id.clone(),
                connection_id: id,
                tool_name: &req.tool_name,
                arguments: &req.arguments,
                call_id: &req.call_id,
                bot_id: req.bot_id,
                run_id: req.run_id,
                claimed_research_readonly: req.research_readonly,
                approval_already_consumed: false,
            },
        )
        .await?;
        return Ok(Json(out));
    }

    let manifest = load_plugin_manifest(&repo, &conn.plugin_key).await;
    let conn_def = manifest
        .as_ref()
        .and_then(|m| m.connections.first())
        .cloned();
    let persistent_spec = botseat_plugins::mcp_client::build_persistent_connector_spec(
        conn.id,
        &conn.plugin_key,
        &conn.config,
        conn_def.as_ref(),
    );
    let is_enterprise_allowed_persistent = persistent_spec
        .as_ref()
        .is_some_and(|s| is_enterprise_whitelisted_persistent_connector(&s.plugin_key, &s.command));

    let is_external_stdio = persistent_spec.is_some()
        || conn
            .config
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(|c| !c.is_empty() && c != "botseat-connector")
        || (find_builtin_manifest(&conn.plugin_key).is_none()
            && conn_def
                .as_ref()
                .is_some_and(|d| d.transport == ConnectorTransport::Stdio));

    if auth.space_type == SpaceType::Enterprise
        && !is_enterprise_allowed_persistent
        && is_external_stdio
    {
        return Err(ApiError::forbidden(
            "enterprise_stdio_forbidden",
            "Enterprise space strictly forbids executing local stdio MCP subprocesses on the server",
        ));
    }
    let discovered: Vec<DiscoveredMcpTool> =
        if let Some(builtin_tools) = native_connection_tools(&conn.plugin_key, &conn.config) {
            builtin_tools
        } else {
            conn.config
                .get("tool_snapshot")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default()
        };

    let ctx = if req.research_readonly {
        ToolInvocationContext::ResearchReadOnly
    } else {
        ToolInvocationContext::BotAgent
    };

    // Find target tool descriptor (may not exist if host-only or unknown)
    let placeholder_tool = DiscoveredMcpTool {
        name: req.tool_name.clone(),
        description: None,
        input_schema: json!({"type": "object"}),
        risk: None,
        annotations: None,
        meta: None,
    };
    let tool_ref = discovered
        .iter()
        .find(|t| t.name == req.tool_name)
        .unwrap_or(&placeholder_tool);

    let (_, gate) = load_owner_tool_catalog_state(&state.pool, &auth.user_id).await?;
    let decision = gate.evaluate(
        state.plugins.policy_hook.as_ref(),
        auth.space_type,
        auth.enterprise_id.clone(),
        &auth.user_id,
        &conn.plugin_key,
        conn_def.as_ref(),
        &discovered,
        &format!("{}:{}", conn.plugin_key, req.tool_name),
        tool_ref,
        ctx,
    )?;

    match decision {
        ToolGateDecision::RequireExternalDraft { platform, tool_id } => {
            return Err(ApiError::conflict(
                "external_draft_required",
                format!("Tool '{tool_id}' must use DraftExternalMessage for '{platform}' review"),
            ));
        }
        ToolGateDecision::RequireApproval {
            reason,
            tool_id,
            is_destructive,
        } => {
            if let Err(err) = repo.expire_overdue_approvals().await {
                tracing::warn!(error = %err, "Failed expiring overdue approvals before write check");
            }
            let args_hash = sha256_hex_bytes(canonical_json_string(&req.arguments).as_bytes());
            // Atomically consume an approved server-side approval matching (owner, callId, connection, tool, argsHash)
            let consumed = repo
                .consume_plugin_tool_write_approval(
                    &auth.user_id,
                    &req.call_id,
                    id,
                    &req.tool_name,
                    &args_hash,
                )
                .await?;

            if consumed.is_none() {
                // Check if an approval already exists for this callId in a terminal/mismatched state
                if let Some(existing) = repo.get_approval_by_source_call_id(&req.call_id).await? {
                    if existing.owner_user_id != auth.user_id {
                        return Err(ApiError::forbidden(
                            "approval_owner_forbidden",
                            "Write approval for this callId belongs to another user",
                        ));
                    }
                    match existing.status {
                        ApprovalStatus::Consumed => {
                            return Err(ApiError::forbidden(
                                "approval_already_consumed",
                                "Write approval for this callId has already been consumed and cannot be replayed",
                            ));
                        }
                        ApprovalStatus::Denied => {
                            return Err(ApiError::forbidden(
                                "approval_denied",
                                "Write approval for this callId was denied by owner",
                            ));
                        }
                        ApprovalStatus::Expired => {
                            return Err(ApiError::forbidden(
                                "approval_expired",
                                "Write approval for this callId has expired",
                            ));
                        }
                        ApprovalStatus::Approved => {
                            return Err(ApiError::forbidden(
                                "approval_payload_mismatch",
                                "Approved callId does not match target connection, tool name, or arguments",
                            ));
                        }
                        ApprovalStatus::Pending
                        | ApprovalStatus::ApprovalPending
                        | ApprovalStatus::VerificationPending => {
                            return Ok(Json(json!({
                                "status": "approval_required",
                                "approvalId": existing.id,
                                "channelId": existing.channel_id,
                                "messageId": existing.message_id,
                                "reason": reason,
                            })));
                        }
                    }
                }

                let now = Utc::now();
                let approval_id = new_uuid_v7();
                let (run_origin_cid, run_subagent_id, run_task_id, run_task_gen) =
                    crate::plugins::drafts_and_bitwarden::resolve_run_approval_context(
                        &state.pool,
                        req.run_id,
                    )
                    .await;
                let approval = ApprovalRequest {
                    id: approval_id,
                    kind: ApprovalKind::HostAction,
                    owner_user_id: auth.user_id.clone(),
                    bot_id: req.bot_id,
                    run_id: req.run_id,
                    channel_id: None,
                    message_id: None,
                    source_call_id: Some(req.call_id.clone()),
                    status: ApprovalStatus::ApprovalPending,
                    policy_version: Some(1),
                    read_lease_digest: None,
                    request_payload: json!({
                        "approvalType": "plugin_tool_write",
                        "connectionId": conn.id.to_string(),
                        "pluginKey": conn.plugin_key,
                        "toolId": tool_id,
                        "toolName": req.tool_name,
                        "argsHash": args_hash,
                        "isDestructive": is_destructive,
                        "arguments": req.arguments,
                        "originChannelId": run_origin_cid.map(|id| id.to_string()),
                        "subagentId": run_subagent_id.map(|id| id.to_string()),
                        "taskId": run_task_id.map(|id| id.to_string()),
                        "generation": run_task_gen,
                    }),
                    decision_payload: None,
                    expires_at: Some(now + Duration::minutes(15)),
                    decided_at: None,
                    consumed_at: None,
                    created_at: now,
                    updated_at: now,
                };
                let (mut saved, _created_new) = repo.insert_or_get_approval(&approval).await?;

                // Link a real approval card message in the originating conversation (`bot_dm` or `bot_side_chat`)
                if saved.channel_id.is_none()
                    && let Some(bot_id) = req.bot_id
                {
                    let channel_id =
                        resolve_owner_bot_dm_channel(&state, bot_id, run_origin_cid).await?;
                    let msg_id = new_uuid_v7();
                    let card_meta = json!({
                        "cardType": "plugin-tool-write",
                        "ownerUserId": auth.user_id,
                        "approvalId": saved.id,
                        "connectionId": conn.id,
                        "pluginKey": conn.plugin_key,
                        "toolId": tool_id,
                        "toolName": req.tool_name,
                        "isDestructive": is_destructive,
                    });
                    sqlx::query(
                        r#"
                        INSERT INTO channel_messages (
                            id, channel_id, sender_kind, sender_bot_id, conversation_source,
                            content, message_status, metadata, created_at, updated_at
                        )
                        VALUES ($1, $2, $3, $4, 'channel', $5, $6, $7, $8, $8)
                        "#,
                    )
                    .bind(msg_id)
                    .bind(channel_id)
                    .bind(MessageSenderKind::Agent.as_str())
                    .bind(bot_id)
                    .bind(format!(
                        "Approval required for plugin tool {}:{}",
                        conn.plugin_key, req.tool_name
                    ))
                    .bind(MessageStatus::Completed.as_str())
                    .bind(&card_meta)
                    .bind(now)
                    .execute(&state.pool)
                    .await?;
                    repo.link_approval_channel_message(saved.id, channel_id, msg_id)
                        .await?;
                    saved.channel_id = Some(channel_id);
                    saved.message_id = Some(msg_id);
                }

                return Ok(Json(json!({
                    "status": "approval_required",
                    "approvalId": saved.id,
                    "channelId": saved.channel_id,
                    "messageId": saved.message_id,
                    "reason": reason,
                })));
            }
        }
        ToolGateDecision::Allow => {}
    }

    // Idempotent call_id check (`63 plugin_invocations`)
    let now = Utc::now();
    let inv = PluginInvocation {
        id: new_uuid_v7(),
        call_id: req.call_id.clone(),
        connection_id: Some(id),
        bot_id: req.bot_id,
        run_id: req.run_id,
        tool_name: req.tool_name.clone(),
        status: PluginInvocationStatus::Running,
        duration_ms: None,
        error: None,
        created_at: now,
        completed_at: None,
    };
    let (existing_inv, created_new) = repo.begin_invocation(&inv).await?;
    if !created_new {
        if existing_inv.tool_name != req.tool_name || existing_inv.connection_id != Some(id) {
            return Err(ApiError::conflict(
                "plugin_call_conflict",
                format!(
                    "callId '{}' was already used for a different tool invocation",
                    req.call_id
                ),
            ));
        }
        return Ok(Json(json!({
            "idempotentReplay": true,
            "invocation": existing_inv,
        })));
    }

    let started = Instant::now();
    let mut secrets = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|err| {
            tracing::warn!(connection_id = %id, error = %err, "Failed decrypting connection secrets; using empty object");
            json!({})
        });

    let persisted_openapi: Option<OpenApiParsedSpec> = conn
        .config
        .get("openapiSpec")
        .and_then(|v| serde_json::from_value(v.clone()).ok());

    // Dispatch to persisted OpenAPI executor, Remote HTTP MCP, isolated Stdio MCP, or real built-in connector client
    let exec_result: Result<Value, ApiError> = if let Some(spec) = persisted_openapi {
        let auth_cfg: OpenApiAuthConfig =
            serde_json::from_value(secrets.clone()).unwrap_or(OpenApiAuthConfig::None);
        let allow_priv = conn
            .config
            .get("allowPrivateEndpoint")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let executor =
            botseat_plugins::openapi::OpenApiExecutor::new(spec, None, auth_cfg, allow_priv)?;
        let res = executor.execute(&req.tool_name, &req.arguments).await?;
        Ok(json!({ "status": res.status, "body": res.body }))
    } else if conn.config.get("managedProvider").and_then(Value::as_str) == Some("pipedream") {
        let client_id = conn
            .config
            .get("clientId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let project_id = conn
            .config
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let app_slug = conn
            .config
            .get("appSlug")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let client_secret = secrets
            .get("clientSecret")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let cfg = PipedreamConfig {
            client_id,
            client_secret,
            project_id,
            environment: conn
                .config
                .get("environment")
                .and_then(Value::as_str)
                .unwrap_or("production")
                .to_owned(),
            api_base_url: conn
                .config
                .get("apiBaseUrl")
                .and_then(Value::as_str)
                .unwrap_or(PIPEDREAM_DEFAULT_API_BASE)
                .to_owned(),
            remote_mcp_url: conn
                .config
                .get("remoteMcpUrl")
                .and_then(Value::as_str)
                .unwrap_or(PIPEDREAM_DEFAULT_MCP_URL)
                .to_owned(),
        };
        let pd = PipedreamConnector::new(cfg)?;
        let safe_args =
            botseat_core::chat::degrade_recognized_mcp_tool_args(&req.tool_name, &req.arguments);
        let res = pd
            .call_app_tool(&auth.user_id, &app_slug, &req.tool_name, safe_args)
            .await?;
        Ok(json!({ "content": res.content, "isError": res.is_error }))
    } else if conn.config.get("managedProvider").and_then(Value::as_str) == Some("composio") {
        let mode = match conn.config.get("mode").and_then(Value::as_str) {
            Some("managed_catalog") => ComposioMode::ManagedCatalog,
            _ => ComposioMode::PersonalMcp,
        };
        let api_key = secrets
            .get("apiKey")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let cfg = ComposioConfig {
            mode,
            api_key,
            mcp_url: conn
                .config
                .get("mcpUrl")
                .and_then(Value::as_str)
                .unwrap_or(COMPOSIO_PERSONAL_MCP_URL)
                .to_owned(),
            api_base_url: conn
                .config
                .get("apiBaseUrl")
                .and_then(Value::as_str)
                .unwrap_or(COMPOSIO_DEFAULT_API_BASE)
                .to_owned(),
        };
        let comp = ComposioConnector::new(cfg)?;
        let safe_args =
            botseat_core::chat::degrade_recognized_mcp_tool_args(&req.tool_name, &req.arguments);
        let res = comp
            .execute_action(&auth.user_id, &req.tool_name, safe_args)
            .await?;
        Ok(json!({ "content": res.content, "isError": res.is_error }))
    } else if {
        refresh_http_oauth_secrets_if_needed(&state, &conn, conn_def.as_ref(), &mut secrets).await;
        true
    } && let Some(endpoint) =
        resolve_http_mcp_endpoint(&conn.config, conn_def.as_ref(), manifest.as_ref(), &secrets)
    {
        let safe_args =
            botseat_core::chat::degrade_recognized_mcp_tool_args(&req.tool_name, &req.arguments);
        let res = call_http_mcp_tool_with_oauth_retry(
            &state,
            &conn,
            conn_def.as_ref(),
            endpoint,
            &mut secrets,
            &req.tool_name,
            safe_args,
        )
        .await?;
        Ok(json!({ "content": res.content, "isError": res.is_error }))
    } else if let Some(transport) = crate::plugins::resolve_persistent_connector_transport(
        &state,
        &auth,
        &conn,
        conn_def.as_ref(),
    )
    .await?
    {
        let timeout = if matches!(req.tool_name.as_str(), "send_file" | "backfill_history") {
            std::time::Duration::from_secs(130)
        } else {
            std::time::Duration::from_secs(50)
        };
        let res = transport
            .call_tool_with_timeout(&req.tool_name, req.arguments.clone(), timeout)
            .await
            .map_err(|e| ApiError::from(e.to_core_error()))?;
        if conn.plugin_key == botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY
            && res.is_error
        {
            let parsed = parse_mcp_call_json_content(&res);
            let expired = parsed
                .get("sessionExpired")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || botseat_plugins::connectors::slack::is_slack_session_expired_message(
                    &res.content.to_string(),
                );
            if expired {
                let reason = parsed
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("invalid_auth");
                let _ =
                    crate::plugins::slack_chrome::mark_slack_connection_expired(&state, id, reason)
                        .await;
            }
        }
        Ok(json!({ "content": res.content, "isError": res.is_error }))
    } else if let Some(client) =
        build_stdio_mcp_client(&state, &repo, &conn, conn_def.as_ref(), &secrets).await?
    {
        let safe_args =
            botseat_core::chat::degrade_recognized_mcp_tool_args(&req.tool_name, &req.arguments);
        let res = client
            .call_tool(&req.tool_name, safe_args)
            .await
            .map_err(|e| ApiError::from(e.to_core_error()))?;
        Ok(json!({ "content": res.content, "isError": res.is_error }))
    } else {
        // Real built-in connector dispatch (ZERO fake success stubs!)
        let empty_values = json!({});
        let raw_values = conn.config.get("values").unwrap_or(&empty_values);
        let enriched_values = if matches!(
            conn.plugin_key.as_str(),
            "wechat" | "feishu-bot" | "dingtalk-bot"
        ) && matches!(
            req.tool_name.as_str(),
            "list_peers" | "connection_status" | "deliver_notification"
        ) {
            let rows = repo
                .list_external_chat_peers(conn.id)
                .await
                .map_err(|e| ApiError::from(e.to_core_error()))?;
            inject_observed_peers(raw_values, &conn.plugin_key, &rows, Utc::now())
        } else if conn.plugin_key == "email" {
            let mut out = raw_values.clone();
            if let Some(obj) = out.as_object_mut() {
                obj.insert(
                    "BOTSEAT_PLUGIN_ACCOUNT_ID".to_owned(),
                    json!(conn.id.to_string()),
                );
            }
            out
        } else {
            raw_values.clone()
        };
        dispatch_builtin_connector_tool(
            &conn.plugin_key,
            &req.tool_name,
            &req.arguments,
            &enriched_values,
            &secrets,
        )
        .await
        .map_err(|err| {
            if err.code() == "connector_runtime_unavailable" {
                ApiError::custom(
                    StatusCode::NOT_IMPLEMENTED,
                    "connector_runtime_unavailable",
                    err.message(),
                    false,
                )
            } else {
                ApiError::from(err)
            }
        })
    };

    let elapsed_ms = started.elapsed().as_millis().min(i32::MAX as u128) as i32;
    match exec_result {
        Ok(mut val) => {
            // Append connector-draft-reminder if email connector executed create_draft via MCP
            if conn_def
                .as_ref()
                .and_then(|c| c.drafts.as_ref())
                .is_some_and(|d| d.platform == "email")
                && req.tool_name == "create_draft"
                && let Some(content_str) = val.get("content").and_then(Value::as_str)
                && !content_str.contains("<system_reminder>")
            {
                val["content"] = json!(EmailConnectorClient::maybe_append_draft_reminder(
                    "create_draft",
                    content_str
                ));
            }
            let finished = repo
                .finish_invocation(
                    &req.call_id,
                    PluginInvocationStatus::Completed,
                    elapsed_ms,
                    None,
                )
                .await?;
            Ok(Json(json!({ "result": val, "invocation": finished })))
        }
        Err(err) => {
            if let Err(fin_err) = repo
                .finish_invocation(
                    &req.call_id,
                    PluginInvocationStatus::Failed,
                    elapsed_ms,
                    Some("invocation_failed"),
                )
                .await
            {
                tracing::warn!(call_id = %req.call_id, error = %fin_err, "Failed recording failed plugin invocation status");
            }
            Err(err)
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DshPairRequest {
    pub host_url: String,
    pub username: String,
    pub password: String,
}

struct DshPairingGuard {
    state: AppState,
    connection_id: Uuid,
}

impl Drop for DshPairingGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = self.state.plugins.dsh_pairing_active.lock() {
            active.remove(&self.connection_id);
        }
    }
}

fn parse_webhook_receipt_millis(cfg: &Value) -> Option<i64> {
    cfg.get("webhookReceivedAt")
        .and_then(Value::as_str)
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis())
}

/// `POST /api/plugin-connections/:id/dsh-pair` (DSH-WEB one-time LAN login pairing)
pub async fn post_dsh_pair(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<DshPairRequest>,
) -> ApiResult<Json<Value>> {
    if req.host_url.trim().is_empty()
        || req.username.trim().is_empty()
        || req.password.is_empty()
        || req.host_url.len() > 4096
        || req.username.len() > 4096
        || req.password.len() > 4096
    {
        return Err(ApiError::bad_request(
            "invalid_dsh_login",
            "Enter the LAN address, username, and password.",
        ));
    }

    {
        let mut active = state
            .plugins
            .dsh_pairing_active
            .lock()
            .expect("dsh_pairing_active");
        if !active.insert(id) {
            return Err(ApiError::conflict(
                "pairing_active",
                "Setup is already running for this account.",
            ));
        }
    }
    let _guard = DshPairingGuard {
        state: state.clone(),
        connection_id: id,
    };

    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    if conn.plugin_key != "dsh-web" {
        return Err(ApiError::conflict(
            "dsh_pairing_unsupported",
            "One-click DSH pairing is only supported for dsh-web connections",
        ));
    }
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::ConfigureConnection,
    )?;

    let dsh_base = crate::plugins::dsh_pairing::dsh_host_base(&req.host_url)?;
    let webhook_url =
        crate::plugins::dsh_pairing::pairing_webhook_url(&state, id, &dsh_base).await?;
    let previous_receipt = std::sync::Arc::new(std::sync::Mutex::new(None::<i64>));
    let previous_receipt_save = previous_receipt.clone();

    let state_for_save = state.clone();
    let auth_for_save = auth.clone();
    crate::plugins::dsh_pairing::pair_dsh_host(
        &req.host_url,
        req.username.trim(),
        &req.password,
        &webhook_url,
        move |mcp_url, token, webhook_secret| {
            let state = state_for_save.clone();
            let auth = auth_for_save.clone();
            let previous_receipt = previous_receipt_save.clone();
            async move {
                let repo = Spec010PluginRepo::new(state.pool.clone());
                let current = repo.get_connection(id).await?.ok_or_else(|| {
                    ApiError::not_found(
                        "plugin_connection_unavailable",
                        "Plugin connection not found",
                    )
                })?;

                let mut cfg = current.config.clone();
                if !cfg.is_object() {
                    cfg = json!({});
                }
                let mut values = cfg
                    .get("values")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                values.insert("MCP_URL".to_owned(), json!(&mcp_url));
                values.remove("mcpUrl");
                cfg["values"] = Value::Object(values);
                cfg["url"] = json!(&mcp_url);
                let next_gen = cfg
                    .get("runtime_generation")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    + 1;
                cfg["runtime_generation"] = json!(next_gen);

                let mut secrets = repo
                    .decrypt_connection_secrets(&current, &state.config.auth_secret)
                    .await
                    .unwrap_or_else(|_| json!({}));
                if !secrets.is_object() {
                    secrets = json!({});
                }
                let sec_map = secrets.as_object_mut().unwrap();
                sec_map.insert("API_TOKEN".to_owned(), json!(&token));
                sec_map.insert("WEBHOOK_SECRET".to_owned(), json!(&webhook_secret));
                sec_map.remove("token");
                sec_map.remove("webhookSecret");

                repo.set_connection_secrets(id, &state.config.auth_secret, &secrets)
                    .await?;
                repo.update_connection_state(
                    id,
                    PluginConnectionStatus::Disconnected,
                    &cfg,
                    None,
                    None,
                )
                .await?;

                // Connect and discover live HTTP MCP tools before DSH-WEB fires `webhook-test`.
                let _ = connect_connection(State(state.clone()), Extension(auth), Path(id)).await?;
                if let Some(after_connect) = repo.get_connection(id).await? {
                    *previous_receipt.lock().expect("previous_receipt") =
                        parse_webhook_receipt_millis(&after_connect.config);
                }
                Ok(())
            }
        },
    )
    .await?;

    let updated = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    let prev_ts = *previous_receipt.lock().expect("previous_receipt");
    let latest_ts = parse_webhook_receipt_millis(&updated.config);
    if latest_ts.is_none_or(|ts| prev_ts.is_some_and(|prev| ts <= prev)) {
        return Err(ApiError::custom(
            StatusCode::BAD_GATEWAY,
            "dsh_receipt_missing",
            "MCP connected. Check the webhook receiving server URL and run setup again.",
            false,
        ));
    }

    Ok(Json(json!({
        "ok": true,
        "paired": true,
        "connection": updated,
        "webhookUrl": webhook_url,
    })))
}

// -----------------------------------------------------------------------------
// External Messaging Bindings (`66 external_messaging_bindings`)
// -----------------------------------------------------------------------------

async fn build_messaging_binding_response(
    repo: &Spec010PluginRepo,
    conn: Option<&PluginConnection>,
    connection_id: Uuid,
) -> ApiResult<Value> {
    let conn_def = if let Some(c) = conn {
        load_connector_def(repo, &c.plugin_key).await
    } else {
        None
    };
    let messaging_def = conn_def.and_then(|d| d.messaging);
    let supported = messaging_def.is_some();
    let platform = messaging_def
        .as_ref()
        .map(|m| m.platform.clone())
        .or_else(|| conn.map(|c| c.plugin_key.clone()));
    let reply_window_hours = messaging_def.as_ref().and_then(|m| m.reply_window_hours);
    let binding = repo
        .get_messaging_binding_by_connection(connection_id)
        .await?;
    let mappings = repo
        .list_channel_mappings_for_connection(connection_id)
        .await
        .unwrap_or_default();

    let last_inbound_at = mappings
        .iter()
        .filter_map(|m| m.last_inbound_at)
        .max()
        .map(|ts| ts.to_rfc3339());
    let last_reminder_from_mappings = mappings
        .iter()
        .filter_map(|m| m.window_reminder_sent_at)
        .max()
        .map(|ts| ts.to_rfc3339());
    let last_reminder_at = binding
        .as_ref()
        .and_then(|b| b.config.get("lastReminderAt"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or(last_reminder_from_mappings);
    let last_reminder_outcome = binding
        .as_ref()
        .and_then(|b| b.config.get("lastReminderOutcome"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    Ok(json!({
        "supported": supported,
        "platform": platform,
        "replyWindowHours": reply_window_hours,
        "binding": binding,
        "diagnostics": {
            "lastInboundAt": last_inbound_at,
            "lastReminderAt": last_reminder_at,
            "lastReminderOutcome": last_reminder_outcome,
            "knownPeers": mappings.len(),
        },
    }))
}

/// `GET /api/plugin-connections/:id/messaging`
pub async fn get_messaging_binding(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?;
    if let Some(ref c) = conn {
        ensure_connection_owner(c, &auth)?;
    }
    let body = build_messaging_binding_response(&repo, conn.as_ref(), id).await?;
    Ok(Json(body))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessagingReminderInput {
    pub enabled: bool,
    pub time: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertMessagingBindingRequest {
    pub bot_id: Uuid,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub platform: Option<String>,
    pub reply_window_hours: Option<i32>,
    pub reminder_enabled: Option<bool>,
    pub reminder_time: Option<String>,
    pub reminder: Option<MessagingReminderInput>,
    pub time_zone: Option<String>,
}

fn default_true() -> bool {
    true
}

/// `PUT /api/plugin-connections/:id/messaging`
pub async fn put_messaging_binding(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpsertMessagingBindingRequest>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::ConfigureMessaging,
    )?;
    if state.config.is_enterprise() {
        let binding_cnt: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM external_messaging_bindings b \
             JOIN plugin_connections c ON c.id = b.connection_id \
             WHERE c.owner_user_id = $1 AND b.enabled = true",
        )
        .bind(&auth.user_id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);
        let is_personal_acct = matches!(
            conn.plugin_key.trim().to_ascii_lowercase().as_str(),
            "whatsapp" | "signal" | "slack-stealth"
        );
        state.enterprise_policy.check_messaging(
            true,
            botseat_core::enterprise::MessagingOp::BindConnector {
                connector_key: &conn.plugin_key,
                is_personal_account: is_personal_acct,
                current_binding_count: u32::try_from(binding_cnt.max(0)).unwrap_or(u32::MAX),
            },
        )?;
    }

    // Target bot MUST exist, belong to owner, and be active (running non-subagent bot)
    let bot_row = sqlx::query("SELECT owner_user_id, status FROM bots WHERE id = $1")
        .bind(req.bot_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| {
            ApiError::conflict(
                "external_target_unavailable",
                "Target bot does not exist or is unavailable",
            )
        })?;
    let bot_owner: String = sqlx::Row::try_get(&bot_row, "owner_user_id")?;
    let bot_status: String = sqlx::Row::try_get(&bot_row, "status")?;
    if bot_owner != auth.user_id || bot_status != BotStatus::Active.as_str() {
        return Err(ApiError::conflict(
            "external_target_unavailable",
            "External messaging target must be an active bot owned by the current user",
        ));
    }

    let conn_def = load_connector_def(&repo, &conn.plugin_key).await;
    let messaging_def = conn_def.and_then(|d| d.messaging);

    let effective_reminder_time = req
        .reminder
        .as_ref()
        .map(|r| r.time.clone())
        .or(req.reminder_time.clone())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let effective_reminder_enabled = req
        .reminder
        .as_ref()
        .map(|r| r.enabled)
        .or(req.reminder_enabled)
        .unwrap_or(effective_reminder_time.is_some());

    if let Some(ref rt) = effective_reminder_time {
        validate_reminder_time(rt)?;
    } else if effective_reminder_enabled {
        return Err(ApiError::bad_request(
            "external_reminder_time_invalid",
            "The reminder time must be HH:MM when daily reminder is enabled",
        ));
    }

    let existing = repo.get_messaging_binding_by_connection(id).await?;
    let mut cfg = existing
        .as_ref()
        .map(|b| b.config.clone())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if let Some(obj) = cfg.as_object_mut() {
        obj.insert(
            "reminderEnabled".to_owned(),
            json!(effective_reminder_enabled),
        );
        if let Some(rt) = effective_reminder_time {
            obj.insert("reminderTime".to_owned(), json!(rt));
        } else if !effective_reminder_enabled {
            obj.remove("reminderTime");
        }
        let tz = req
            .time_zone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                obj.get("timeZone")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "UTC".to_owned());
        obj.insert("timeZone".to_owned(), json!(tz));
    }

    let now = Utc::now();
    let platform = req
        .platform
        .or_else(|| messaging_def.as_ref().map(|m| m.platform.clone()))
        .unwrap_or_else(|| conn.plugin_key.clone());
    let reply_window_hours = req
        .reply_window_hours
        .or_else(|| messaging_def.as_ref().and_then(|m| m.reply_window_hours))
        .or_else(|| existing.as_ref().and_then(|b| b.reply_window_hours));

    let binding = ExternalMessagingBinding {
        id: new_uuid_v7(),
        platform,
        connection_id: id,
        bot_id: req.bot_id,
        enabled: req.enabled,
        inbound_cursor: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        reply_window_hours,
        config: cfg,
        created_at: now,
        updated_at: now,
    };
    let _saved = repo.upsert_messaging_binding(&binding).await?;
    state.wakeup.notify();
    let body = build_messaging_binding_response(&repo, Some(&conn), id).await?;
    Ok(Json(body))
}

/// `DELETE /api/plugin-connections/:id/messaging`
pub async fn delete_messaging_binding(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    if let Some(conn) = repo.get_connection(id).await? {
        ensure_connection_owner(&conn, &auth)?;
    }
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ConfigureMessaging)?;
    let deleted = repo.delete_messaging_binding(id).await?;
    state.wakeup.notify();
    Ok(Json(json!({ "deleted": deleted })))
}

// -----------------------------------------------------------------------------
// Outbound Notification Subscriptions (`plugin_connections.config.notification_subscription`)
// -----------------------------------------------------------------------------

/// `GET /api/plugin-connections/:id/notifications`
pub async fn get_notification_subscription(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    let sub: NotificationSubscriptionConfig = conn
        .config
        .get("notification_subscription")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    Ok(Json(json!({ "subscription": sub })))
}

/// `PUT /api/plugin-connections/:id/notifications`
pub async fn put_notification_subscription(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(sub): Json<NotificationSubscriptionConfig>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::ConfigureNotifications,
    )?;
    if sub.enabled {
        state.enterprise_policy.check_push_notify(
            state.config.is_enterprise(),
            botseat_core::enterprise::PushNotifyOp::ExternalSubscription {
                connector_key: &conn.plugin_key,
            },
        )?;
    }
    if !sub.enabled
        && let Err(err) = repo
            .cancel_pending_notifications_for_connection(id, "subscription_disabled")
            .await
    {
        tracing::warn!(connection_id = %id, error = %err, "Failed cancelling pending notifications when disabling subscription");
    }
    let mut cfg = conn.config.clone();
    cfg["notification_subscription"] = serde_json::to_value(&sub).unwrap_or_else(|_| json!({}));
    repo.update_connection_state(id, conn.status, &cfg, None, conn.last_error.as_deref())
        .await?;
    Ok(Json(json!({ "subscription": sub })))
}

/// `POST /api/plugin-connections/:id/notifications/test`
pub async fn test_notification_subscription(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    ensure_connection_owner(&conn, &auth)?;
    state.plugins.check_policy(
        &auth,
        Some(&conn.plugin_key),
        PluginPolicyAction::ConfigureNotifications,
    )?;
    state.enterprise_policy.check_push_notify(
        state.config.is_enterprise(),
        botseat_core::enterprise::PushNotifyOp::ExternalSubscription {
            connector_key: &conn.plugin_key,
        },
    )?;

    let manifest = load_plugin_manifest(&repo, &conn.plugin_key).await;
    let conn_def = manifest
        .as_ref()
        .and_then(|m| m.connections.first())
        .cloned();
    let mut secrets = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));

    // Spec 010.6: Generic manifest-driven `notifications.deliverTool` dispatch for external MCP plugins
    if let Some(notif_def) = conn_def.as_ref().and_then(|d| d.notifications.as_ref())
        && NotificationChannelKind::from_plugin_key(&conn.plugin_key).is_none()
    {
        let now = Utc::now();
        let delivery_id = new_uuid_v7();
        let payload = json!({
            "deliveryId": delivery_id,
            "category": "test",
            "title": "BotSeat Notification Test",
            "body": "Outbound notification channel is connected and working.",
            "occurredAt": now.to_rfc3339(),
            "notification": {
                "category": "test",
                "title": "BotSeat Notification Test",
                "body": "Outbound notification channel is connected and working.",
                "occurredAt": now.to_rfc3339(),
            }
        });
        let call_res = if let Some(transport) =
            crate::plugins::resolve_persistent_connector_transport(
                &state,
                &auth,
                &conn,
                conn_def.as_ref(),
            )
            .await?
        {
            transport
                .call_tool(&notif_def.deliver_tool, payload)
                .await
                .map_err(|e| ApiError::from(e.to_core_error()))?
        } else if {
            refresh_http_oauth_secrets_if_needed(&state, &conn, conn_def.as_ref(), &mut secrets)
                .await;
            true
        } && let Some(endpoint) =
            resolve_http_mcp_endpoint(&conn.config, conn_def.as_ref(), manifest.as_ref(), &secrets)
        {
            let headers =
                build_http_mcp_headers_with_def(conn_def.as_ref(), &conn.config, &secrets);
            let client = HttpMcpClient::new(&endpoint, headers, DEFAULT_HTTP_MCP_TIMEOUT)
                .map_err(|e| ApiError::from(e.to_core_error()))?;
            client
                .call_tool(&notif_def.deliver_tool, payload)
                .await
                .map_err(|e| ApiError::from(e.to_core_error()))?
        } else {
            if auth.space_type == SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_stdio_forbidden",
                    "Enterprise space strictly forbids executing local stdio MCP subprocesses on the server",
                ));
            }
            if let Some(client) =
                build_stdio_mcp_client(&state, &repo, &conn, conn_def.as_ref(), &secrets).await?
            {
                client
                    .call_tool(&notif_def.deliver_tool, payload)
                    .await
                    .map_err(|e| ApiError::from(e.to_core_error()))?
            } else {
                return Err(ApiError::bad_request(
                    "notifications_unsupported",
                    format!(
                        "Plugin '{}' has no reachable MCP transport for '{}'",
                        conn.plugin_key, notif_def.deliver_tool
                    ),
                ));
            }
        };
        let secret_vals = collect_secret_values(&secrets);
        let parsed = redact_json_value(parse_mcp_call_json_content(&call_res), &secret_vals);
        let sent = !call_res.is_error
            && (parsed.get("status").and_then(Value::as_str) == Some("sent")
                || parsed.get("sent").and_then(Value::as_bool) == Some(true)
                || parsed.get("status").is_none() && parsed.get("sent").is_none());
        let retryable = parsed
            .get("retryable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let err_msg = parsed
            .get("message")
            .or_else(|| parsed.get("error"))
            .and_then(Value::as_str)
            .map(|s| redact_text(s, &secret_vals));
        return Ok(Json(json!({
            "outcome": {
                "sent": sent,
                "retryable": retryable,
                "error": err_msg,
                "providerResponse": parsed,
            }
        })));
    }

    let kind = NotificationChannelKind::from_plugin_key(&conn.plugin_key).ok_or_else(|| {
        ApiError::bad_request(
            "notifications_unsupported",
            format!(
                "Plugin '{}' does not support outbound notifications",
                conn.plugin_key
            ),
        )
    })?;
    let empty_values = json!({});
    let values = conn.config.get("values").unwrap_or(&empty_values);
    let req = build_notification_channel_request(
        kind,
        values,
        &secrets,
        false,
        PluginNotificationDeliveryInput {
            delivery_id: new_uuid_v7(),
            category: NotificationCategory::Test,
            title: "BotSeat Notification Test".to_owned(),
            body: "Outbound notification channel is connected and working.".to_owned(),
            occurred_at: Utc::now(),
        },
    )?;
    let outcome = deliver_outbound_notification(&req).await?;
    Ok(Json(json!({ "outcome": outcome })))
}

fn resolve_bearer_token(secrets: &Value) -> Option<&str> {
    let oauth = secrets.get("oauth");
    let oauth_tokens = oauth.and_then(|o| o.get("tokens"));
    [
        secrets.get("token"),
        secrets.get("API_TOKEN"),
        secrets.get("GITHUB_TOKEN"),
        secrets.get("access_token"),
        secrets.get("bearerToken"),
        oauth.and_then(|o| o.get("access_token")),
        oauth.and_then(|o| o.get("accessToken")),
        oauth_tokens.and_then(|t| t.get("access_token")),
        oauth_tokens.and_then(|t| t.get("accessToken")),
        secrets.get("values").and_then(|v| v.get("token")),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .map(str::trim)
    .find(|s| !s.is_empty())
}

/// Best-effort refresh of expiring OAuth 2.1 access tokens for HTTP MCP connections
/// (e.g. Notion) before building outbound `Authorization: Bearer ...` headers.
async fn refresh_http_oauth_secrets_if_needed(
    state: &AppState,
    conn: &PluginConnection,
    conn_def: Option<&PluginConnectorDef>,
    secrets: &mut Value,
) {
    let is_http_oauth = conn_def
        .is_some_and(|d| d.transport == ConnectorTransport::Http && d.auth == ConnectorAuth::Oauth);
    let has_token_endpoint = conn
        .config
        .get("oauthMeta")
        .and_then(|m| m.get("tokenEndpoint"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if !is_http_oauth || !has_token_endpoint {
        return;
    }
    if let Ok(fresh_token) =
        crate::plugins::oauth_and_device::ensure_fresh_oauth_access_token(state, conn.id).await
    {
        apply_fresh_access_token(secrets, &fresh_token);
    }
}

/// Point the in-memory secrets at a freshly obtained access token before rebuilding headers.
fn apply_fresh_access_token(secrets: &mut Value, fresh_token: &str) {
    if !secrets.is_object() {
        *secrets = json!({});
    }
    secrets["access_token"] = json!(fresh_token);
    if let Some(oauth_obj) = secrets.get_mut("oauth").and_then(Value::as_object_mut) {
        oauth_obj.insert("accessToken".to_owned(), json!(fresh_token));
        oauth_obj.insert("access_token".to_owned(), json!(fresh_token));
    }
}

/// Call an HTTP MCP tool; when the provider rejects the OAuth token with HTTP 401, refresh it
/// once through the shared locked refresh path and retry (the request never ran).
async fn call_http_mcp_tool_with_oauth_retry(
    state: &AppState,
    conn: &PluginConnection,
    conn_def: Option<&PluginConnectorDef>,
    endpoint: String,
    secrets: &mut Value,
    tool_name: &str,
    args: Value,
) -> ApiResult<McpCallResult> {
    let build_client = |secrets: &Value| {
        let headers = build_http_mcp_headers_with_def(conn_def, &conn.config, secrets);
        HttpMcpClient::new(endpoint.clone(), headers, DEFAULT_HTTP_MCP_TIMEOUT)
            .map_err(|e| ApiError::from(e.to_core_error()))
    };
    match build_client(secrets)?
        .call_tool(tool_name, args.clone())
        .await
    {
        Err(err)
            if err.is_unauthorized()
                && botseat_plugins::oauth_refresh::is_refreshable_oauth_connection(
                    &conn.config,
                ) =>
        {
            let fresh = crate::plugins::oauth_and_device::refresh_oauth_access_token(
                state,
                conn.id,
                botseat_plugins::oauth_refresh::OAuthRefreshMode::Rejected {
                    rejected_token: botseat_plugins::oauth_refresh::extract_access_token(secrets),
                },
            )
            .await?;
            apply_fresh_access_token(secrets, &fresh);
            build_client(secrets)?
                .call_tool(tool_name, args)
                .await
                .map_err(|e| ApiError::from(e.to_core_error()))
        }
        other => other.map_err(|e| ApiError::from(e.to_core_error())),
    }
}

/// Build effective HTTP MCP request headers in deterministic precedence order (Spec 014 H3):
/// 1. Non-sensitive static `connector.headers` from `PluginManifest`
/// 2. Guided personal `connector.setup.fields` with `header_name` rendered via `value_template`
///    from `secrets.values` / top-level `secrets`
/// 3. Explicit `secrets.headers` (e.g. enterprise-shared encrypted headers or online installs)
/// 4. Fallback `Authorization: Bearer <token>` when no Authorization header is present.
pub(crate) fn build_http_mcp_headers_with_def(
    conn_def: Option<&PluginConnectorDef>,
    config: &Value,
    secrets: &Value,
) -> BTreeMap<String, String> {
    botseat_plugins::build_http_mcp_headers(conn_def, config, secrets)
}

fn collect_secret_values(secrets: &Value) -> Vec<&str> {
    let mut out = Vec::new();
    fn walk<'a>(val: &'a Value, out: &mut Vec<&'a str>) {
        match val {
            Value::String(s) if !s.trim().is_empty() => out.push(s.as_str()),
            Value::Array(arr) => {
                for item in arr {
                    walk(item, out);
                }
            }
            Value::Object(map) => {
                for v in map.values() {
                    walk(v, out);
                }
            }
            _ => {}
        }
    }
    walk(secrets, &mut out);
    out
}

fn redact_json_value(val: Value, secrets: &[&str]) -> Value {
    if secrets.is_empty() {
        return val;
    }
    match val {
        Value::String(s) => Value::String(redact_text(&s, secrets)),
        Value::Array(arr) => Value::Array(
            arr.into_iter()
                .map(|v| redact_json_value(v, secrets))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (k, redact_json_value(v, secrets)))
                .collect(),
        ),
        other => other,
    }
}

pub(crate) fn resolve_http_mcp_endpoint(
    cfg: &Value,
    conn_def: Option<&PluginConnectorDef>,
    manifest: Option<&PluginManifest>,
    secrets: &Value,
) -> Option<String> {
    let resolve_candidate = |raw: &str| -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.contains("${") {
            let vars = build_template_vars_with_defaults(None, cfg, conn_def, manifest, secrets);
            let substituted = substitute_template(trimmed, &vars);
            if substituted.contains("${") || substituted.trim().is_empty() {
                return None;
            }
            Some(substituted)
        } else {
            Some(trimmed.to_owned())
        }
    };
    if let Some(explicit) = cfg
        .get("url")
        .or_else(|| cfg.get("values").and_then(|v| v.get("MCP_URL")))
        .or_else(|| cfg.get("values").and_then(|v| v.get("mcpUrl")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return resolve_candidate(explicit);
    }
    let def = conn_def?;
    if def.transport != ConnectorTransport::Http {
        return None;
    }
    let ep = def.endpoint.as_deref()?.trim();
    let resolved_ep = resolve_candidate(ep)?;
    let has_headers = secrets
        .get("headers")
        .and_then(Value::as_object)
        .is_some_and(|h| !h.is_empty());
    if def.auth == ConnectorAuth::None || resolve_bearer_token(secrets).is_some() || has_headers {
        return Some(resolved_ep);
    }
    None
}

pub(crate) async fn load_plugin_manifest(
    repo: &Spec010PluginRepo,
    plugin_key: &str,
) -> Option<PluginManifest> {
    if let Some(m) = find_builtin_manifest(plugin_key) {
        return Some(m);
    }
    repo.get_installation(plugin_key)
        .await
        .ok()
        .flatten()
        .and_then(|inst| serde_json::from_value::<PluginManifest>(inst.manifest).ok())
}

async fn build_stdio_mcp_client(
    state: &AppState,
    repo: &Spec010PluginRepo,
    conn: &PluginConnection,
    conn_def: Option<&PluginConnectorDef>,
    secrets: &Value,
) -> ApiResult<Option<StdioMcpClient>> {
    let explicit_cmd = conn
        .config
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if find_builtin_manifest(&conn.plugin_key).is_some()
        && explicit_cmd.is_none_or(|c| c == "botseat-connector")
    {
        return Ok(None);
    }
    let manifest = load_plugin_manifest(repo, &conn.plugin_key).await;
    let plugin_root =
        crate::plugins::resolve_installed_package_root(state, repo, &conn.plugin_key).await;
    let runtime_env =
        crate::plugins::resolve_plugin_runtime_env_for_connection(state, manifest.as_ref(), None)
            .await?;
    let Some(launch) = resolve_stdio_connector_launch_with_manifest(
        &conn.config,
        conn_def,
        manifest.as_ref(),
        secrets,
        plugin_root.as_deref(),
        &runtime_env,
    ) else {
        return Ok(None);
    };
    if launch.command == "botseat-connector" {
        return Ok(None);
    }
    Ok(Some(
        StdioMcpClient::new(
            launch.command,
            launch.args,
            launch.env,
            DEFAULT_HTTP_MCP_TIMEOUT,
        )
        .with_cwd(launch.cwd),
    ))
}

fn replace_core_error_message(
    mut err: botseat_core::CoreError,
    safe_msg: String,
) -> botseat_core::CoreError {
    match &mut err {
        botseat_core::CoreError::Validation { message, .. }
        | botseat_core::CoreError::Unauthorized { message, .. }
        | botseat_core::CoreError::Forbidden { message, .. }
        | botseat_core::CoreError::NotFound { message, .. }
        | botseat_core::CoreError::Conflict { message, .. }
        | botseat_core::CoreError::Unprocessable { message, .. }
        | botseat_core::CoreError::UpgradeRequired { message, .. }
        | botseat_core::CoreError::Unavailable { message, .. } => {
            *message = safe_msg;
        }
    }
    err
}

async fn load_connector_def(
    repo: &Spec010PluginRepo,
    plugin_key: &str,
) -> Option<PluginConnectorDef> {
    if let Some(conn) =
        find_builtin_manifest(plugin_key).and_then(|m| m.connections.into_iter().next())
    {
        return Some(conn);
    }
    if let Ok(Some(inst)) = repo.get_installation(plugin_key).await
        && let Ok(manifest) = serde_json::from_value::<PluginManifest>(inst.manifest)
        && let Some(conn) = manifest.connections.into_iter().next()
    {
        return Some(conn);
    }
    None
}

pub(crate) fn email_uses_http_gateway(cfg: &Value) -> bool {
    let Some(values) = cfg.get("values").and_then(Value::as_object) else {
        return false;
    };
    values
        .get("SMTP_GATEWAY_URL")
        .or_else(|| values.get("SMTP_SERVER"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.starts_with("http://") || s.starts_with("https://"))
}

pub(crate) fn validate_bitwarden_url(raw_url: &str, allow_local_test_http: bool) -> ApiResult<()> {
    if allow_local_test_http {
        let parsed = validate_self_hosted_endpoint(raw_url, true)?;
        let is_loopback = parsed
            .host_str()
            .is_some_and(|h| matches!(h, "127.0.0.1" | "localhost" | "::1" | "[::1]"));
        if !is_loopback {
            return Err(ApiError::bad_request(
                "invalid_bitwarden_server_url",
                "Local HTTP override for Bitwarden is restricted to loopback hosts only",
            ));
        }
        return Ok(());
    }
    validate_bitwarden_server_origin(raw_url)?;
    Ok(())
}
