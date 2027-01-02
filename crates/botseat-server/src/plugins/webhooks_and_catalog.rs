//! Signed plugin webhooks (`POST /api/plugin-webhooks/:connectionId`),
//! and Requirement 9 Platform Leverage routes (OpenAPI 3.x import, Pipedream/Composio dual-track,
//! and smart `LazyToolCatalog` view/search/load/pin/permission endpoints).

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use botseat_core::PluginPolicyAction;
use botseat_core::enums::{PluginConnectionStatus, PluginInstallationStatus};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{PluginConnection, PluginInstallation, PluginWorkItem};
use botseat_db::{IdempotencyAcquire, IdempotencyRepo, Spec010PluginRepo};
use botseat_plugins::host_gate::{DiscoveredMcpTool, filter_bot_visible_tools};
use botseat_plugins::lazy_catalog::{CatalogToolEntry, LazyToolCatalog, ToolPinMode};
use botseat_plugins::managed_catalog::{
    ComposioConfig, ComposioConnector, ComposioMode, PipedreamConfig, PipedreamConnector,
};
use botseat_plugins::manifest::{
    ComponentKind, ConnectorAuth, ConnectorTransport, PluginConnectorDef, PluginLocalizedText,
    PluginManifest, sha256_hex_bytes,
};
use botseat_plugins::openapi::{OpenApiAuthConfig, parse_openapi_3x};
use botseat_plugins::permission_gate::ToolPermissionMode;
use botseat_plugins::work_tracking::{
    MAX_WEBHOOK_PAYLOAD_BYTES, RawExternalWorkSession, reduce_external_work_session,
    verify_plugin_webhook,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::plugins::{
    connection_visible_to, load_owner_managed_catalog_creds, load_owner_tool_catalog_state,
    save_owner_lazy_catalog_config, save_owner_managed_catalog_creds, save_owner_tool_permission,
    save_owner_tool_permissions, save_owner_tool_pin_overrides,
};
use crate::state::AppState;

// =============================================================================
// Public Signed Plugin Webhook Receiver (`POST /api/plugin-webhooks/:connectionId`)
// =============================================================================

/// `POST /api/plugin-webhooks/:connectionId`
/// Enforces:
/// 1. Body size ≤ 64 KiB (`413 webhook_payload_too_large`)
/// 2. `hmac-sha256-timestamp-dot-body` signature (`±300s` + constant-time verify, `401 invalid_webhook_signature`)
/// 3. `idempotency_keys(scope, key)` 24h deduplication on `(connection_id, event_id)`
/// 4. Declarative 7-state reduction, Bot attribution via local `plugin_invocations`,
///    and atomic `plugin_work.changed` public event emission.
pub async fn receive_plugin_webhook(
    State(state): State<AppState>,
    Path(connection_id): Path<Uuid>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    if body.len() > MAX_WEBHOOK_PAYLOAD_BYTES {
        return Err(ApiError::payload_too_large(
            "webhook_payload_too_large",
            format!("Webhook payload exceeds {MAX_WEBHOOK_PAYLOAD_BYTES} bytes"),
        ));
    }

    let repo = Spec010PluginRepo::new(state.pool.clone());
    let conn = repo.get_connection(connection_id).await?.ok_or_else(|| {
        ApiError::not_found(
            "plugin_connection_unavailable",
            "Plugin connection not found",
        )
    })?;
    let secrets = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .unwrap_or_else(|_| json!({}));
    let webhook_secret = secrets
        .get("WEBHOOK_SECRET")
        .or_else(|| secrets.get("webhookSecret"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::unauthorized(
                "invalid_webhook_signature",
                "Webhook secret is not configured on this connection",
            )
        })?;

    let ts_str = headers
        .get("x-codingns-timestamp")
        .or_else(|| headers.get("x-botseat-timestamp"))
        .or_else(|| headers.get("x-webhook-timestamp"))
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            ApiError::unauthorized(
                "invalid_webhook_signature",
                "Missing webhook timestamp header",
            )
        })?;
    let ts_secs: i64 = ts_str.trim().parse().map_err(|_| {
        ApiError::unauthorized(
            "invalid_webhook_signature",
            "Invalid webhook timestamp header",
        )
    })?;
    let sig_hex = headers
        .get("x-codingns-signature")
        .or_else(|| headers.get("x-botseat-signature"))
        .or_else(|| headers.get("x-webhook-signature"))
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            ApiError::unauthorized(
                "invalid_webhook_signature",
                "Missing webhook signature header",
            )
        })?;

    let received_at = Utc::now();
    verify_plugin_webhook(
        webhook_secret.as_bytes(),
        ts_secs,
        sig_hex,
        &body,
        received_at,
    )?;

    // Atomically record last verified webhook receipt timestamp on the connection config
    // without clobbering concurrent config updates.
    let received_iso = received_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let _ = sqlx::query(
        "UPDATE plugin_connections \
         SET config = jsonb_set(COALESCE(config, '{}'::jsonb), '{webhookReceivedAt}', to_jsonb($2::text), true), \
             updated_at = NOW() \
         WHERE id = $1",
    )
    .bind(connection_id)
    .bind(&received_iso)
    .execute(&state.pool)
    .await;

    let payload: Value = serde_json::from_slice(&body)
        .map_err(|e| ApiError::bad_request("invalid_webhook_json", e.to_string()))?;

    let event_id = payload
        .get("eventId")
        .or_else(|| payload.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| sha256_hex_bytes(&body));

    if payload.get("eventType").and_then(Value::as_str) == Some("webhook.test") {
        return Ok(Json(json!({
            "accepted": true,
            "test": true,
            "eventId": event_id,
            "webhookReceivedAt": received_iso,
        })));
    }

    // 24h idempotency deduplication via `05 idempotency_keys`
    let idem_repo = IdempotencyRepo::new(state.pool.clone());
    let scope = format!("plugin_webhook:{connection_id}");
    let body_hash = sha256_hex_bytes(&body);
    let acquired = idem_repo
        .begin(&scope, &event_id, &body_hash, 24 * 60 * 60)
        .await?;
    let IdempotencyAcquire::Acquired { lease_stamp } = acquired else {
        return Ok(Json(json!({
            "accepted": true,
            "duplicate": true,
            "eventId": event_id,
        })));
    };

    // Reduce work session & resolve trusted Bot attribution strictly from local `plugin_invocations`
    let mut work_item_id = None;
    let mut emitted_event = false;

    let excluded_scopes: std::collections::HashSet<String> = conn
        .config
        .get("values")
        .and_then(|v| {
            v.get("EXCLUDED_WORKSPACES")
                .or_else(|| v.get("excludedWorkspaceIds"))
        })
        .and_then(Value::as_str)
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let parsed_dsh_session = parse_dsh_webhook_session(&payload, &state.pool, connection_id).await;
    let raw_session_opt = match parsed_dsh_session {
        Some(raw) => Some(raw),
        None => payload.get("session").and_then(|session_val| {
            serde_json::from_value::<RawExternalWorkSession>(session_val.clone()).ok()
        }),
    };

    if let Some(raw_session) = raw_session_opt
        && !raw_session
            .scope_id
            .as_deref()
            .is_some_and(|sid| excluded_scopes.contains(sid))
        && let Some(reduced) = reduce_external_work_session(&raw_session)
    {
        let default_created_by = if conn.plugin_key == "dsh-web" {
            "session_create"
        } else {
            "start_session"
        };
        let created_by_tool = payload
            .get("createdByTool")
            .and_then(Value::as_str)
            .unwrap_or(default_created_by);
        let call_id_hint = payload.get("sourceCallId").and_then(Value::as_str);
        let bot_attr = repo
            .find_bot_attribution(connection_id, created_by_tool, call_id_hint)
            .await?;

        let now = Utc::now();
        let wi = PluginWorkItem {
            id: new_uuid_v7(),
            connection_id,
            external_id: reduced.external_id.clone(),
            agent_type: reduced.agent_type.clone(),
            bot_id: bot_attr.map(|(b, _)| b),
            state: reduced.state.as_str().to_owned(),
            attention: reduced.attention.map(|a| a.as_str().to_owned()),
            summary: json!({
                "title": raw_session.title,
                "scopeId": raw_session.scope_id,
                "workspace": raw_session.extra.get("workspaceName").and_then(Value::as_str).or(raw_session.scope_id.as_deref()),
                "detail": raw_session.extra.get("summary").and_then(Value::as_str),
                "attentionRef": raw_session.extra.get("attentionRef").and_then(Value::as_str),
                "actor": raw_session.extra.get("actor").and_then(Value::as_str),
                "requestRunId": bot_attr.and_then(|(_,run)|run),
                "revision": reduced.revision,
                "attribution": if bot_attr.is_some() { "bot" } else { "external" },
                "agentIconDataUrl": reduced.agent_icon_data_url,
            }),
            updated_at: now,
            created_at: now,
        };
        let (saved, changed) = repo
            .upsert_work_item_and_emit_event(&wi, &conn.plugin_key, reduced.revision)
            .await?;
        work_item_id = Some(saved.id);
        emitted_event = changed;
        if changed {
            state.wakeup.notify();
        }
    }

    let response_body = json!({
        "accepted": true,
        "duplicate": false,
        "eventId": event_id,
        "workItemId": work_item_id,
        "pluginWorkChangedEmitted": emitted_event,
    });
    idem_repo
        .complete(&scope, &event_id, lease_stamp, 200, &response_body)
        .await?;

    Ok(Json(response_body))
}

/// Map DSH-WEB's native webhook payload (`eventType` + `session.id` + `workspace.id` + `data.*`)
/// into `RawExternalWorkSession` with a monotonically advancing revision.
async fn parse_dsh_webhook_session(
    payload: &Value,
    pool: &sqlx::PgPool,
    connection_id: Uuid,
) -> Option<RawExternalWorkSession> {
    let event_type = payload.get("eventType").and_then(Value::as_str)?;
    let session = payload.get("session")?;
    let external_id = session
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();

    let data = payload.get("data").unwrap_or(&Value::Null);
    let (
        raw_status,
        has_pending_question,
        has_pending_permission,
        has_error,
        summary,
        attention_ref,
    ) = match event_type {
        "session.completed" => (
            "completed",
            false,
            false,
            false,
            data.get("lastMessage").and_then(Value::as_str),
            None,
        ),
        "session.failed" => {
            let err_code = data.get("errorCode").and_then(Value::as_str);
            let aborted = err_code == Some("SESSION_ABORTED");
            (
                if aborted { "interrupted" } else { "failed" },
                false,
                false,
                !aborted,
                data.get("errorMessage").and_then(Value::as_str),
                err_code,
            )
        }
        "session.question_asked" => {
            let q_text = data
                .get("questions")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|q| q.get("text"))
                .and_then(Value::as_str);
            (
                "waiting_owner",
                true,
                false,
                false,
                q_text,
                data.get("callId").and_then(Value::as_str),
            )
        }
        "session.permission_requested" => (
            "waiting_owner",
            false,
            true,
            false,
            data.get("reason").and_then(Value::as_str),
            data.get("requestId").and_then(Value::as_str),
        ),
        _ => return None,
    };

    let current_rev: i64 = sqlx::query_scalar(
        "SELECT COALESCE((summary->>'revision')::bigint, 0) \
         FROM plugin_work_items WHERE connection_id = $1 AND external_id = $2",
    )
    .bind(connection_id)
    .bind(&external_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .unwrap_or(0);
    let next_rev = u32::try_from(current_rev.saturating_add(1)).unwrap_or(u32::MAX);

    let workspace = payload.get("workspace");
    let scope_id = workspace
        .and_then(|w| w.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let workspace_name = workspace
        .and_then(|w| w.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    Some(RawExternalWorkSession {
        external_id,
        scope_id,
        title: session
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned),
        raw_status: raw_status.to_owned(),
        has_pending_question,
        has_pending_permission,
        has_error,
        is_subagent: false,
        is_blank: false,
        agent_type: session
            .get("adapterName")
            .or_else(|| session.get("agentType"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        agent_icon_data_url: None,
        revision: next_rev,
        extra: json!({
            "workspaceName": workspace_name,
            "summary": summary,
            "attentionRef": attention_ref,
            "actor": payload.get("agentId").and_then(Value::as_str),
            "eventType": event_type,
        }),
    })
}

// =============================================================================
// Requirement 9: Platform Leverage Routes (OpenAPI 3.x, Pipedream, Composio, LazyToolCatalog)
// =============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportOpenApiRequest {
    pub name: String,
    pub spec_text: String,
    pub base_url_override: Option<String>,
    #[serde(default)]
    pub auth: Option<OpenApiAuthConfig>,
    #[serde(default)]
    pub allow_private_endpoint: bool,
}

/// `POST /api/plugins/openapi/import` (zero new tables — reuses `plugin_installations` & `plugin_connections`)
pub async fn import_openapi_connector(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<ImportOpenApiRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ImportOpenApi)?;

    let mut parsed = parse_openapi_3x(req.spec_text.as_bytes())?;
    if let Some(ref ov) = req.base_url_override
        && !ov.trim().is_empty()
    {
        parsed.base_url = ov.trim_end_matches('/').to_owned();
    }
    let tools = parsed.to_discovered_tools();
    let conn_id = new_uuid_v7();
    let slug: String = req
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_owned();
    let slug = if slug.is_empty() {
        conn_id.simple().to_string()[..8].to_owned()
    } else {
        slug
    };
    let plugin_key = format!("openapi.{slug}");
    let now = Utc::now();
    let repo = Spec010PluginRepo::new(state.pool.clone());

    let display_name = if req.name.trim().is_empty() {
        parsed.title.clone()
    } else {
        req.name.trim().to_owned()
    };
    let manifest = PluginManifest {
        schema_version: 1,
        key: plugin_key.clone(),
        version: parsed.version.clone(),
        name: PluginLocalizedText {
            en: display_name.clone(),
            zh_cn: Some(display_name.clone()),
        },
        description: PluginLocalizedText {
            en: format!("OpenAPI 3.x connector ({})", parsed.base_url),
            zh_cn: Some(format!("OpenAPI 3.x 连接器（{}）", parsed.base_url)),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: None,
        connections: vec![PluginConnectorDef {
            id: "openapi".to_owned(),
            transport: ConnectorTransport::Http,
            auth: match req.auth.as_ref() {
                Some(OpenApiAuthConfig::None) | None => ConnectorAuth::None,
                Some(_) => ConnectorAuth::Token,
            },
            oauth: None,
            endpoint: Some(parsed.base_url.clone()),
            headers: Default::default(),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: None,
            tools: Vec::new(),
            events: None,
            drafts: None,
            messaging: None,
            work_tracking: None,
            device_link: None,
            notifications: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    };

    repo.upsert_installation(&PluginInstallation {
        id: new_uuid_v7(),
        plugin_key: plugin_key.clone(),
        version: parsed.version.clone(),
        source_id: None,
        status: PluginInstallationStatus::Installed,
        manifest: serde_json::to_value(&manifest).unwrap_or_else(|_| json!({})),
        install_path: format!("openapi/{plugin_key}"),
        sha256: sha256_hex_bytes(req.spec_text.as_bytes()),
        created_at: now,
        updated_at: now,
    })
    .await?;

    let conn = PluginConnection {
        id: conn_id,
        plugin_key: plugin_key.clone(),
        account_label: display_name,
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": auth.user_id,
            "kind": "openapi_3x",
            "baseUrl": parsed.base_url,
            "openapiSpec": parsed,
            "tool_snapshot": tools,
            "allowPrivateEndpoint": req.allow_private_endpoint,
        }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    };
    repo.insert_connection(&conn).await?;

    let auth_cfg = req.auth.unwrap_or(OpenApiAuthConfig::None);
    repo.set_connection_secrets(
        conn_id,
        &state.config.auth_secret,
        &serde_json::to_value(&auth_cfg).unwrap_or_else(|_| json!({})),
    )
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "connection": conn,
            "toolCount": tools.len(),
            "tools": tools,
        })),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipedreamConfigUpdate {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub project_id: Option<String>,
    pub environment: Option<String>,
    pub api_base_url: Option<String>,
    pub remote_mcp_url: Option<String>,
    #[serde(default)]
    pub clear: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioConfigUpdate {
    pub mode: Option<String>,
    pub api_key: Option<String>,
    pub mcp_url: Option<String>,
    pub api_base_url: Option<String>,
    #[serde(default)]
    pub clear: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutManagedCatalogConfigRequest {
    pub pipedream: Option<PipedreamConfigUpdate>,
    pub composio: Option<ComposioConfigUpdate>,
}

pub(crate) async fn resolve_effective_pipedream_config(
    state: &AppState,
    owner_user_id: &str,
) -> ApiResult<(Option<PipedreamConfig>, &'static str)> {
    let saved =
        load_owner_managed_catalog_creds(&state.pool, &state.config.auth_secret, owner_user_id)
            .await?;
    if let Some(cfg) = saved.pipedream {
        return Ok((Some(cfg), "saved"));
    }
    if let Some(cfg) = PipedreamConfig::from_env() {
        return Ok((Some(cfg), "env"));
    }
    Ok((None, "none"))
}

pub(crate) async fn resolve_effective_composio_config(
    state: &AppState,
    owner_user_id: &str,
) -> ApiResult<(Option<ComposioConfig>, &'static str)> {
    let saved =
        load_owner_managed_catalog_creds(&state.pool, &state.config.auth_secret, owner_user_id)
            .await?;
    if let Some(cfg) = saved.composio {
        return Ok((Some(cfg), "saved"));
    }
    if let Some(cfg) = ComposioConfig::managed_from_env() {
        return Ok((Some(cfg), "env"));
    }
    Ok((None, "none"))
}

fn managed_catalog_config_json(
    pd: &(Option<PipedreamConfig>, &'static str),
    comp: &(Option<ComposioConfig>, &'static str),
) -> Value {
    let pd_json = match &pd.0 {
        Some(cfg) => json!({
            "configured": true,
            "source": pd.1,
            "projectId": cfg.project_id,
            "clientId": cfg.client_id,
            "hasClientSecret": !cfg.client_secret.trim().is_empty(),
            "environment": cfg.environment,
            "apiBaseUrl": cfg.api_base_url,
            "remoteMcpUrl": cfg.remote_mcp_url,
        }),
        None => json!({
            "configured": false,
            "source": "none",
            "projectId": "",
            "clientId": "",
            "hasClientSecret": false,
            "environment": "production",
            "apiBaseUrl": botseat_plugins::managed_catalog::PIPEDREAM_DEFAULT_API_BASE,
            "remoteMcpUrl": botseat_plugins::managed_catalog::PIPEDREAM_DEFAULT_MCP_URL,
        }),
    };
    let comp_json = match &comp.0 {
        Some(cfg) => json!({
            "configured": true,
            "source": comp.1,
            "mode": match cfg.mode {
                ComposioMode::ManagedCatalog => "managed_catalog",
                ComposioMode::PersonalMcp => "personal_mcp",
            },
            "hasApiKey": !cfg.api_key.trim().is_empty(),
            "mcpUrl": cfg.mcp_url,
            "apiBaseUrl": cfg.api_base_url,
        }),
        None => json!({
            "configured": false,
            "source": "none",
            "mode": "personal_mcp",
            "hasApiKey": false,
            "mcpUrl": botseat_plugins::managed_catalog::COMPOSIO_PERSONAL_MCP_URL,
            "apiBaseUrl": botseat_plugins::managed_catalog::COMPOSIO_DEFAULT_API_BASE,
        }),
    };
    json!({
        "pipedream": pd_json,
        "composio": comp_json,
    })
}

/// `GET /api/plugins/managed-catalog/config`
pub async fn get_managed_catalog_config(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageManagedCatalog)?;
    let pd = resolve_effective_pipedream_config(&state, &auth.user_id).await?;
    let comp = resolve_effective_composio_config(&state, &auth.user_id).await?;
    Ok(Json(managed_catalog_config_json(&pd, &comp)))
}

/// `PUT /api/plugins/managed-catalog/config`
pub async fn put_managed_catalog_config(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<PutManagedCatalogConfigRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageManagedCatalog)?;

    let mut saved =
        load_owner_managed_catalog_creds(&state.pool, &state.config.auth_secret, &auth.user_id)
            .await?;

    if let Some(pd_patch) = req.pipedream {
        if pd_patch.clear {
            saved.pipedream = None;
        } else {
            let existing = saved.pipedream.as_ref();
            let client_id = pd_patch
                .client_id
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| existing.map(|e| e.client_id.clone()))
                .unwrap_or_default();
            let project_id = pd_patch
                .project_id
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| existing.map(|e| e.project_id.clone()))
                .unwrap_or_default();
            let client_secret = pd_patch
                .client_secret
                .filter(|s| !s.trim().is_empty())
                .or_else(|| existing.map(|e| e.client_secret.clone()))
                .unwrap_or_default();
            if client_id.is_empty() || project_id.is_empty() || client_secret.is_empty() {
                return Err(ApiError::bad_request(
                    "pipedream_credentials_incomplete",
                    "Pipedream requires projectId, clientId, and clientSecret",
                ));
            }
            let environment = pd_patch
                .environment
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| existing.map(|e| e.environment.clone()))
                .unwrap_or_else(|| "production".to_owned());
            let api_base_url = pd_patch
                .api_base_url
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| existing.map(|e| e.api_base_url.clone()))
                .unwrap_or_else(|| {
                    botseat_plugins::managed_catalog::PIPEDREAM_DEFAULT_API_BASE.to_owned()
                });
            let remote_mcp_url = pd_patch
                .remote_mcp_url
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| existing.map(|e| e.remote_mcp_url.clone()))
                .unwrap_or_else(|| {
                    botseat_plugins::managed_catalog::PIPEDREAM_DEFAULT_MCP_URL.to_owned()
                });
            saved.pipedream = Some(PipedreamConfig {
                client_id,
                client_secret,
                project_id,
                environment,
                api_base_url,
                remote_mcp_url,
            });
        }
    }

    if let Some(comp_patch) = req.composio {
        if comp_patch.clear {
            saved.composio = None;
        } else {
            let existing = saved.composio.as_ref();
            let api_key = comp_patch
                .api_key
                .filter(|s| !s.trim().is_empty())
                .or_else(|| existing.map(|e| e.api_key.clone()))
                .unwrap_or_default();
            if api_key.is_empty() {
                return Err(ApiError::bad_request(
                    "composio_credentials_incomplete",
                    "Composio requires an API key",
                ));
            }
            let mode = match comp_patch.mode.as_deref() {
                Some("managed_catalog") => ComposioMode::ManagedCatalog,
                Some("personal_mcp") => ComposioMode::PersonalMcp,
                _ => existing
                    .map(|e| e.mode)
                    .unwrap_or(ComposioMode::PersonalMcp),
            };
            let mcp_url = comp_patch
                .mcp_url
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| existing.map(|e| e.mcp_url.clone()))
                .unwrap_or_else(|| {
                    botseat_plugins::managed_catalog::COMPOSIO_PERSONAL_MCP_URL.to_owned()
                });
            let api_base_url = comp_patch
                .api_base_url
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| existing.map(|e| e.api_base_url.clone()))
                .unwrap_or_else(|| {
                    botseat_plugins::managed_catalog::COMPOSIO_DEFAULT_API_BASE.to_owned()
                });
            saved.composio = Some(ComposioConfig {
                mode,
                api_key,
                mcp_url,
                api_base_url,
            });
        }
    }

    save_owner_managed_catalog_creds(
        &state.pool,
        &state.config.auth_secret,
        &auth.user_id,
        &saved,
    )
    .await?;

    let pd = resolve_effective_pipedream_config(&state, &auth.user_id).await?;
    let comp = resolve_effective_composio_config(&state, &auth.user_id).await?;
    Ok(Json(managed_catalog_config_json(&pd, &comp)))
}

#[derive(Debug, Deserialize)]
pub struct ManagedAppsQuery {
    pub q: Option<String>,
}

/// `GET /api/plugins/managed-catalog/pipedream/apps?q=...`
pub async fn list_pipedream_apps(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<ManagedAppsQuery>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageManagedCatalog)?;
    let (cfg_opt, _) = resolve_effective_pipedream_config(&state, &auth.user_id).await?;
    let cfg = cfg_opt.ok_or_else(|| {
        ApiError::bad_request(
            "pipedream_not_configured",
            "Pipedream credentials are not configured yet (save in UI or set PIPEDREAM_* env vars)",
        )
    })?;
    let pd = PipedreamConnector::new(cfg)?;
    let apps = pd.list_apps(query.q.as_deref()).await?;
    Ok(Json(json!({ "apps": apps })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipedreamConnectTokenRequest {
    pub app_slug: Option<String>,
    #[serde(default)]
    pub allowed_origins: Vec<String>,
}

/// `POST /api/plugins/managed-catalog/pipedream/connect-token`
pub async fn create_pipedream_connect_token(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<PipedreamConnectTokenRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageManagedCatalog)?;
    let (cfg_opt, _) = resolve_effective_pipedream_config(&state, &auth.user_id).await?;
    let cfg = cfg_opt.ok_or_else(|| {
        ApiError::bad_request(
            "pipedream_not_configured",
            "Pipedream credentials are not configured yet (save in UI or set PIPEDREAM_* env vars)",
        )
    })?;
    let pd = PipedreamConnector::new(cfg)?;
    let mut tok = pd
        .create_connect_token(&auth.user_id, &req.allowed_origins)
        .await?;
    if let Some(slug) = req
        .app_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !tok.connect_link_url.is_empty()
        && !tok.connect_link_url.contains("app=")
    {
        let sep = if tok.connect_link_url.contains('?') {
            '&'
        } else {
            '?'
        };
        tok.connect_link_url.push(sep);
        tok.connect_link_url.push_str("app=");
        tok.connect_link_url.push_str(
            &percent_encoding::utf8_percent_encode(slug, percent_encoding::NON_ALPHANUMERIC)
                .to_string(),
        );
    }
    Ok(Json(
        serde_json::to_value(tok).unwrap_or_else(|_| json!({})),
    ))
}

/// `GET /api/plugins/managed-catalog/composio/apps?q=...`
pub async fn list_composio_apps(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<ManagedAppsQuery>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageManagedCatalog)?;
    let (cfg_opt, _) = resolve_effective_composio_config(&state, &auth.user_id).await?;
    let cfg = cfg_opt.ok_or_else(|| {
        ApiError::bad_request(
            "composio_not_configured",
            "Composio credentials are not configured yet (save in UI or set COMPOSIO_API_KEY)",
        )
    })?;
    let fingerprint = sha256_hex_bytes(format!("{}|{}", cfg.api_base_url, cfg.api_key).as_bytes());
    let comp = ComposioConnector::new(cfg)?;
    let mut apps =
        crate::plugins::online_directory::cached_composio_apps(&comp, &fingerprint).await?;
    if let Some(q) = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
    {
        apps.retain(|a| {
            a.key.to_ascii_lowercase().contains(&q)
                || a.name.to_ascii_lowercase().contains(&q)
                || a.description
                    .as_deref()
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .contains(&q)
        });
    }
    apps.truncate(60);
    Ok(Json(json!({ "apps": apps })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposioInitiateRequest {
    pub app_key: String,
    pub redirect_uri: Option<String>,
}

/// `POST /api/plugins/managed-catalog/composio/initiate`
pub async fn initiate_composio_connection(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<ComposioInitiateRequest>,
) -> ApiResult<Json<Value>> {
    state.plugins.check_policy(
        &auth,
        Some("composio"),
        PluginPolicyAction::ManageManagedCatalog,
    )?;
    let (cfg_opt, _) = resolve_effective_composio_config(&state, &auth.user_id).await?;
    let cfg = cfg_opt.ok_or_else(|| {
        ApiError::bad_request(
            "composio_not_configured",
            "Composio credentials are not configured yet (save in UI or set COMPOSIO_API_KEY)",
        )
    })?;
    let app_key = req.app_key.trim();
    if app_key.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "appKey is required",
        ));
    }
    let comp = ComposioConnector::new(cfg)?;
    let redirect_uri = req
        .redirect_uri
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://app.composio.dev");
    let res = comp
        .initiate_connection(&auth.user_id, app_key, redirect_uri)
        .await?;
    let redirect_url = res
        .get("redirectUrl")
        .or_else(|| res.get("redirect_url"))
        .or_else(|| res.get("connectionUrl"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(Json(json!({
        "redirectUrl": redirect_url,
        "raw": res,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectPipedreamRequest {
    pub app_slug: String,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub project_id: Option<String>,
    pub environment: Option<String>,
    pub api_base_url: Option<String>,
    pub remote_mcp_url: Option<String>,
}

/// `POST /api/plugins/managed-catalog/pipedream/connect`
pub async fn connect_pipedream_app(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<ConnectPipedreamRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let app_slug = req.app_slug.trim().to_owned();
    if app_slug.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "appSlug is required",
        ));
    }
    state.plugins.check_policy(
        &auth,
        Some(&format!("pipedream.{app_slug}")),
        PluginPolicyAction::ManageManagedCatalog,
    )?;

    let (fallback_opt, _) = resolve_effective_pipedream_config(&state, &auth.user_id).await?;
    let client_id = req
        .client_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| fallback_opt.as_ref().map(|c| c.client_id.clone()))
        .ok_or_else(|| {
            ApiError::bad_request(
                "pipedream_not_configured",
                "Pipedream clientId is missing (save credentials in UI or set PIPEDREAM_* env vars)",
            )
        })?;
    let client_secret = req
        .client_secret
        .filter(|s| !s.trim().is_empty())
        .or_else(|| fallback_opt.as_ref().map(|c| c.client_secret.clone()))
        .ok_or_else(|| {
            ApiError::bad_request(
                "pipedream_not_configured",
                "Pipedream clientSecret is missing (save credentials in UI or set PIPEDREAM_* env vars)",
            )
        })?;
    let project_id = req
        .project_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| fallback_opt.as_ref().map(|c| c.project_id.clone()))
        .ok_or_else(|| {
            ApiError::bad_request(
                "pipedream_not_configured",
                "Pipedream projectId is missing (save credentials in UI or set PIPEDREAM_* env vars)",
            )
        })?;

    let cfg = PipedreamConfig {
        client_id,
        client_secret: client_secret.clone(),
        project_id,
        environment: req
            .environment
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_opt.as_ref().map(|c| c.environment.clone()))
            .unwrap_or_else(|| "production".to_owned()),
        api_base_url: req
            .api_base_url
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_opt.as_ref().map(|c| c.api_base_url.clone()))
            .unwrap_or_else(|| {
                botseat_plugins::managed_catalog::PIPEDREAM_DEFAULT_API_BASE.to_owned()
            }),
        remote_mcp_url: req
            .remote_mcp_url
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_opt.as_ref().map(|c| c.remote_mcp_url.clone()))
            .unwrap_or_else(|| {
                botseat_plugins::managed_catalog::PIPEDREAM_DEFAULT_MCP_URL.to_owned()
            }),
    };
    let pd = PipedreamConnector::new(cfg.clone())?;
    let discovered = pd.discover_app_tools(&auth.user_id, &app_slug).await?;
    let visible = filter_bot_visible_tools(None, &discovered);

    let now = Utc::now();
    let conn_id = new_uuid_v7();
    let plugin_key = format!("pipedream.{app_slug}");
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let manifest = PluginManifest {
        schema_version: 1,
        key: plugin_key.clone(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: format!("Pipedream: {app_slug}"),
            zh_cn: Some(format!("Pipedream: {app_slug}")),
        },
        description: PluginLocalizedText {
            en: format!("Pipedream Connect remote MCP integration for '{app_slug}'"),
            zh_cn: Some(format!("Pipedream Connect 远程 MCP 连接器（{app_slug}）")),
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: None,
        connections: vec![PluginConnectorDef {
            id: "pipedream".to_owned(),
            transport: ConnectorTransport::Http,
            auth: ConnectorAuth::Token,
            oauth: None,
            endpoint: Some(cfg.remote_mcp_url.clone()),
            headers: Default::default(),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: None,
            tools: Vec::new(),
            events: None,
            drafts: None,
            messaging: None,
            work_tracking: None,
            device_link: None,
            notifications: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    };
    repo.upsert_installation(&PluginInstallation {
        id: new_uuid_v7(),
        plugin_key: plugin_key.clone(),
        version: "1.0.0".to_owned(),
        source_id: None,
        status: PluginInstallationStatus::Installed,
        manifest: serde_json::to_value(&manifest).unwrap_or_else(|_| json!({})),
        install_path: format!("pipedream/{plugin_key}"),
        sha256: sha256_hex_bytes(plugin_key.as_bytes()),
        created_at: now,
        updated_at: now,
    })
    .await?;

    let conn = PluginConnection {
        id: conn_id,
        plugin_key,
        account_label: format!("Pipedream: {app_slug}"),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": auth.user_id,
            "managedProvider": "pipedream",
            "appSlug": app_slug,
            "clientId": cfg.client_id,
            "projectId": cfg.project_id,
            "environment": cfg.environment,
            "apiBaseUrl": cfg.api_base_url,
            "remoteMcpUrl": cfg.remote_mcp_url,
            "tool_snapshot": visible,
        }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    };
    repo.insert_connection(&conn).await?;
    repo.set_connection_secrets(
        conn_id,
        &state.config.auth_secret,
        &json!({ "clientSecret": client_secret }),
    )
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({ "connection": conn, "tools": visible })),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectComposioRequest {
    pub app_slug: Option<String>,
    pub app_name: Option<String>,
    pub mode: Option<String>, // "personal_mcp" | "managed_catalog"
    pub api_key: Option<String>,
    pub mcp_url: Option<String>,
    pub api_base_url: Option<String>,
}

/// `POST /api/plugins/managed-catalog/composio/connect`
pub async fn connect_composio_app(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<ConnectComposioRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let app_slug = req
        .app_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let plugin_key = match &app_slug {
        Some(slug) => format!("composio.{slug}"),
        None => "composio".to_owned(),
    };
    let display_name = match (
        &app_slug,
        req.app_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(_), Some(name)) => format!("Composio: {name}"),
        (Some(slug), None) => format!("Composio: {slug}"),
        (None, _) => "Composio".to_owned(),
    };

    state.plugins.check_policy(
        &auth,
        Some(&plugin_key),
        PluginPolicyAction::ManageManagedCatalog,
    )?;

    let (fallback_opt, _) = resolve_effective_composio_config(&state, &auth.user_id).await?;
    let api_key = req
        .api_key
        .filter(|s| !s.trim().is_empty())
        .or_else(|| fallback_opt.as_ref().map(|c| c.api_key.clone()))
        .ok_or_else(|| {
            ApiError::bad_request(
                "composio_not_configured",
                "Composio apiKey is missing (save credentials in UI or set COMPOSIO_API_KEY)",
            )
        })?;

    let mode = match req.mode.as_deref() {
        Some("managed_catalog") => ComposioMode::ManagedCatalog,
        Some("personal_mcp") => ComposioMode::PersonalMcp,
        _ => fallback_opt
            .as_ref()
            .map(|c| c.mode)
            .unwrap_or(ComposioMode::PersonalMcp),
    };
    let mode_str = match mode {
        ComposioMode::ManagedCatalog => "managed_catalog",
        ComposioMode::PersonalMcp => "personal_mcp",
    };
    let cfg = ComposioConfig {
        mode,
        api_key: api_key.clone(),
        mcp_url: req
            .mcp_url
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_opt.as_ref().map(|c| c.mcp_url.clone()))
            .unwrap_or_else(|| {
                botseat_plugins::managed_catalog::COMPOSIO_PERSONAL_MCP_URL.to_owned()
            }),
        api_base_url: req
            .api_base_url
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_opt.as_ref().map(|c| c.api_base_url.clone()))
            .unwrap_or_else(|| {
                botseat_plugins::managed_catalog::COMPOSIO_DEFAULT_API_BASE.to_owned()
            }),
    };
    let comp = ComposioConnector::new(cfg.clone())?;
    let discovered = comp.discover_tools().await?;
    let visible = filter_bot_visible_tools(None, &discovered);

    let now = Utc::now();
    let conn_id = new_uuid_v7();
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let manifest = PluginManifest {
        schema_version: 1,
        key: plugin_key.clone(),
        version: "1.0.0".to_owned(),
        name: PluginLocalizedText {
            en: display_name.clone(),
            zh_cn: Some(display_name.clone()),
        },
        description: match &app_slug {
            Some(slug) => PluginLocalizedText {
                en: format!("Composio integration for '{slug}'"),
                zh_cn: Some(format!("Composio 托管应用集成（{slug}）")),
            },
            None => PluginLocalizedText {
                en: "Composio managed connector catalog (Personal MCP & Managed API)".to_owned(),
                zh_cn: Some("Composio 托管连接器目录（支持个人 MCP 与部署级目录）".to_owned()),
            },
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: None,
        connections: vec![PluginConnectorDef {
            id: "composio".to_owned(),
            transport: ConnectorTransport::Http,
            auth: ConnectorAuth::Token,
            oauth: None,
            endpoint: Some(cfg.mcp_url.clone()),
            headers: Default::default(),
            command: None,
            args: Vec::new(),
            cwd: None,
            env: std::collections::BTreeMap::new(),
            persistent_state: false,
            setup: None,
            tools: Vec::new(),
            events: None,
            drafts: None,
            messaging: None,
            work_tracking: None,
            device_link: None,
            notifications: None,
            storage: None,
        }],
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    };
    repo.upsert_installation(&PluginInstallation {
        id: new_uuid_v7(),
        plugin_key: plugin_key.clone(),
        version: "1.0.0".to_owned(),
        source_id: None,
        status: PluginInstallationStatus::Installed,
        manifest: serde_json::to_value(&manifest).unwrap_or_else(|_| json!({})),
        install_path: format!("composio/{plugin_key}"),
        sha256: sha256_hex_bytes(plugin_key.as_bytes()),
        created_at: now,
        updated_at: now,
    })
    .await?;

    let mut conn_config = json!({
        "ownerUserId": auth.user_id,
        "managedProvider": "composio",
        "mode": mode_str,
        "mcpUrl": cfg.mcp_url,
        "apiBaseUrl": cfg.api_base_url,
        "tool_snapshot": visible,
    });
    if let (Some(slug), Some(obj)) = (&app_slug, conn_config.as_object_mut()) {
        obj.insert("appSlug".to_owned(), json!(slug));
    }

    let conn = PluginConnection {
        id: conn_id,
        plugin_key,
        account_label: display_name,
        status: PluginConnectionStatus::Ready,
        config: conn_config,
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    };
    repo.insert_connection(&conn).await?;
    repo.set_connection_secrets(
        conn_id,
        &state.config.auth_secret,
        &json!({ "apiKey": api_key }),
    )
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({ "connection": conn, "tools": visible })),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogViewQuery {
    pub task_context: Option<String>,
    pub threshold: Option<usize>,
}

async fn build_live_catalog(
    state: &AppState,
    auth: &AuthContext,
    threshold_override: Option<usize>,
) -> ApiResult<LazyToolCatalog> {
    let (mut cfg, _) = load_owner_tool_catalog_state(&state.pool, &auth.user_id).await?;
    if let Some(t) = threshold_override {
        cfg.threshold = t;
    }
    let mut catalog = LazyToolCatalog::new(cfg);
    let repo = Spec010PluginRepo::new(state.pool.clone());
    for conn in repo.list_connections(None).await? {
        if conn.status != PluginConnectionStatus::Ready || !connection_visible_to(&conn, auth) {
            continue;
        }
        let tools: Vec<DiscoveredMcpTool> = conn
            .config
            .get("tool_snapshot")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        for tool in tools {
            catalog.register_tool(CatalogToolEntry {
                tool_id: format!("{}:{}", conn.plugin_key, tool.name),
                group: conn.plugin_key.clone(),
                connection_id: conn.id.to_string(),
                plugin_key: conn.plugin_key.clone(),
                descriptor: tool,
            });
        }
    }
    Ok(catalog)
}

/// `GET /api/plugins/tool-catalog/view`
pub async fn get_lazy_tool_catalog_view(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<CatalogViewQuery>,
) -> ApiResult<Json<Value>> {
    let catalog = build_live_catalog(&state, &auth, q.threshold).await?;
    let view = catalog.resolve_view(q.task_context.as_deref().unwrap_or(""), Utc::now());
    Ok(Json(
        serde_json::to_value(view).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
pub struct CatalogSearchRequest {
    pub query: Option<String>,
    pub group: Option<String>,
    pub limit: Option<usize>,
}

/// `POST /api/plugins/tool-catalog/search`
pub async fn search_lazy_tool_catalog(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CatalogSearchRequest>,
) -> ApiResult<Json<Value>> {
    let catalog = build_live_catalog(&state, &auth, None).await?;
    let hits = catalog.search(
        req.query.as_deref(),
        req.group.as_deref(),
        req.limit.unwrap_or(50),
    );
    Ok(Json(json!({ "hits": hits })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogLoadRequest {
    pub tool_ids: Vec<String>,
}

/// `POST /api/plugins/tool-catalog/load`
pub async fn load_lazy_tool_catalog(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CatalogLoadRequest>,
) -> ApiResult<Json<Value>> {
    let catalog = build_live_catalog(&state, &auth, None).await?;
    let res = catalog.load_tools(&req.tool_ids)?;
    Ok(Json(
        serde_json::to_value(res).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPinOverrideRequest {
    pub tool_id: String,
    pub mode: ToolPinMode,
    pub threshold: Option<usize>,
}

/// `PUT /api/plugins/tool-catalog/pin` (persists per-owner atomically to `system_settings(namespace = 'tool_catalog')` — 0 new tables!)
pub async fn set_tool_pin_override(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<SetPinOverrideRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ConfigureConnection)?;
    let snapshot = save_owner_tool_pin_overrides(
        &state.pool,
        &auth.user_id,
        &[req.tool_id],
        req.mode,
        req.threshold,
    )
    .await?;
    Ok(Json(json!({ "ok": true, "config": snapshot })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPinOverridesBatchRequest {
    pub tool_ids: Vec<String>,
    pub mode: ToolPinMode,
    pub threshold: Option<usize>,
}

fn dedupe_nonempty_tool_ids(raw_ids: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(raw_ids.len());
    let mut seen = std::collections::HashSet::with_capacity(raw_ids.len());
    for raw in raw_ids {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// `PUT /api/plugins/tool-catalog/pins` (atomic batch per-owner loading-mode overrides)
pub async fn set_tool_pin_overrides_batch(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<SetPinOverridesBatchRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ConfigureConnection)?;
    let tool_ids = dedupe_nonempty_tool_ids(req.tool_ids);
    let snapshot = save_owner_tool_pin_overrides(
        &state.pool,
        &auth.user_id,
        &tool_ids,
        req.mode,
        req.threshold,
    )
    .await?;
    Ok(Json(json!({
        "ok": true,
        "updatedCount": tool_ids.len(),
        "toolIds": tool_ids,
        "mode": req.mode,
        "config": snapshot,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPermissionOverrideRequest {
    pub tool_id: String,
    pub mode: ToolPermissionMode,
}

/// `PUT /api/plugins/tool-catalog/permission` (persists per-owner to `system_settings(namespace = 'tool_catalog')`)
pub async fn set_tool_permission_override(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<SetPermissionOverrideRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ConfigureConnection)?;
    save_owner_tool_permission(&state.pool, &auth.user_id, &req.tool_id, req.mode).await?;
    Ok(Json(json!({
        "ok": true,
        "toolId": req.tool_id,
        "mode": req.mode,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetPermissionOverridesBatchRequest {
    pub tool_ids: Vec<String>,
    pub mode: ToolPermissionMode,
}

/// `PUT /api/plugins/tool-catalog/permissions` (atomic batch per-owner permission overrides)
pub async fn set_tool_permission_overrides_batch(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<SetPermissionOverridesBatchRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ConfigureConnection)?;
    let tool_ids = dedupe_nonempty_tool_ids(req.tool_ids);
    if !tool_ids.is_empty() {
        let updates: Vec<(String, ToolPermissionMode)> =
            tool_ids.iter().map(|id| (id.clone(), req.mode)).collect();
        save_owner_tool_permissions(&state.pool, &auth.user_id, &updates).await?;
    }
    Ok(Json(json!({
        "ok": true,
        "updatedCount": tool_ids.len(),
        "toolIds": tool_ids,
        "mode": req.mode,
    })))
}

/// `POST /api/plugins/tool-catalog/reset` — return every plugin tool to the smart defaults
/// (Spec 005.4 smart mode).
pub async fn reset_tool_catalog_overrides(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ConfigureConnection)?;
    super::reset_owner_tool_overrides(&state.pool, &auth.user_id).await?;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCatalogThresholdRequest {
    pub threshold: usize,
}

/// `PUT /api/plugins/tool-catalog/threshold`
pub async fn set_tool_catalog_threshold(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<SetCatalogThresholdRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ConfigureConnection)?;
    let (mut cfg, _) = load_owner_tool_catalog_state(&state.pool, &auth.user_id).await?;
    cfg.threshold = req.threshold.clamp(1, 200);
    let snapshot = save_owner_lazy_catalog_config(&state.pool, &auth.user_id, &cfg).await?;
    Ok(Json(json!({ "ok": true, "config": snapshot })))
}
