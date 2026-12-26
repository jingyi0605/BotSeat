//! Enterprise Plugin Center HTTP routes (`FP-082`):
//! - Personal mode: zero Hub calls, unrestricted local catalog/MCP/sources
//! - Enterprise mode: Default-Deny Hub policy, uncached real-time `install-check`,
//!   Pathway 3 private `.zip` SHA-256 verified download, Pathway 4 intranet HTTP-MCP synthesis
//!   & execution with instance-local encrypted personal credentials, runtime revocation (`403 enterprise_plugin_revoked`),
//!   and always-allowed uninstall/disconnect (`canUninstall = true`).

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use botseat_core::enterprise::{
    EnterprisePluginPolicyStatus, is_default_blocked_enterprise_plugin,
    normalize_enterprise_plugin_key, synthesize_enterprise_mcp_definition,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::NewEvent;
use botseat_db::{
    EventLogRepo, Spec010PluginRepo, Spec011PluginRepo, decrypt_secret, encrypt_secret,
};
use botseat_plugins::{call_enterprise_mcp_jsonrpc, default_builtin_plugin_catalog};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct CatalogQuery {
    pub refresh: Option<String>,
}

/// `GET /api/plugins/catalog`
pub async fn get_plugin_catalog(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(q): Query<CatalogQuery>,
) -> ApiResult<Json<Value>> {
    let force_refresh = q
        .refresh
        .as_deref()
        .is_some_and(|v| matches!(v, "1" | "true" | "TRUE"));
    let hub_cfg = state.config.plugin_hub_config();
    let policy = state
        .enterprise
        .plugin_policy
        .get_effective_policy(&hub_cfg, &auth.user_id, force_refresh)
        .await;

    if !policy.managed {
        return Ok(Json(json!({
            "managed": false,
            "policyStatus": "synced",
            "allowCustomMcp": true,
            "allowCustomPluginSources": true,
            "plugins": default_builtin_plugin_catalog(),
        })));
    }

    if policy.policy_status != EnterprisePluginPolicyStatus::Synced {
        return Err(ApiError::unavailable(
            "enterprise_plugin_policy_unavailable",
            "Enterprise plugin policy is unavailable; failing closed",
        ));
    }

    let mut plugins = Vec::with_capacity(policy.allowed_plugins.len());
    for item in policy.allowed_plugins.values() {
        if !item.enabled {
            continue;
        }
        if item.source_origin == "enterprise_mcp" {
            if let Ok(synth) = synthesize_enterprise_mcp_definition(item) {
                plugins.push(serde_json::to_value(synth).unwrap_or_else(|_| json!({})));
            }
        } else {
            let mut val = serde_json::to_value(item).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("canUninstall".to_owned(), Value::Bool(true));
            }
            plugins.push(val);
        }
    }

    Ok(Json(json!({
        "managed": true,
        "policyStatus": "synced",
        "policyVersion": policy.policy_version,
        "allowCustomMcp": policy.allow_custom_mcp,
        "allowCustomPluginSources": policy.allow_custom_plugin_sources,
        "plugins": plugins,
    })))
}

/// `GET /api/plugins/installed`
pub async fn get_installed_plugins(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = Spec011PluginRepo::new(state.pool.clone());
    let installed = repo.list_installations().await?;
    let connections = repo.list_connections(None).await?;

    let policy = state
        .enterprise
        .plugin_policy
        .get_effective_policy(&state.config.plugin_hub_config(), &auth.user_id, false)
        .await;

    let items: Vec<Value> = installed
        .into_iter()
        .map(|inst| {
            let revoked = policy.managed
                && (policy.policy_status != EnterprisePluginPolicyStatus::Synced
                    || policy.check_plugin_allowed(&inst.plugin_key).is_err());
            json!({
                "id": inst.id,
                "pluginKey": inst.plugin_key,
                "version": inst.version,
                "status": inst.status.as_str(),
                "revokedByPolicy": revoked,
                "canUninstall": true,
                "manifest": inst.manifest,
                "sha256": inst.sha256,
            })
        })
        .collect();

    Ok(Json(json!({
        "managed": policy.managed,
        "installed": items,
        "connections": connections,
    })))
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct InstallPluginRequest {
    #[serde(default)]
    pub version: Option<String>,
}

/// `POST /api/plugins/{plugin_key}/install`
/// Always bypasses local policy cache and executes real-time Hub `POST /api/v1/app-plugins/:key/install-check`.
pub async fn post_install_plugin(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(raw_key): Path<String>,
    body: Option<Json<InstallPluginRequest>>,
) -> ApiResult<Response> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let plugin_key = normalize_enterprise_plugin_key(&raw_key);
    let hub_cfg = state.config.plugin_hub_config();
    let repo = Spec011PluginRepo::new(state.pool.clone());

    let (version, manifest, install_path, sha256) = if hub_cfg.is_enterprise {
        // Real-time uncached install-check against Hub (`FP-082` Req 7.4)
        let allowed_item = state
            .enterprise
            .plugin_policy
            .install_check(&hub_cfg, &auth.user_id, &plugin_key)
            .await?;

        // Fetch fresh policy item details if install-check didn't embed full item
        let effective_item = match allowed_item {
            Some(item) => Some(item),
            None => {
                let pol = state
                    .enterprise
                    .plugin_policy
                    .get_effective_policy(&hub_cfg, &auth.user_id, false)
                    .await;
                pol.allowed_plugins.get(&plugin_key).cloned()
            }
        };

        if let Some(item) = effective_item {
            match item.source_origin.as_str() {
                "enterprise_custom" => {
                    // Pathway 3: Download private .zip and enforce strict SHA-256 + path traversal guard
                    let dl_path = item.package_download_path.as_deref().ok_or_else(|| {
                        ApiError::bad_request(
                            "plugin_package_invalid",
                            "Enterprise custom plugin missing packageDownloadPath",
                        )
                    })?;
                    let expected_sha = item.package_sha256.as_deref().ok_or_else(|| {
                        ApiError::bad_request(
                            "plugin_package_invalid",
                            "Enterprise custom plugin missing packageSha256",
                        )
                    })?;
                    let cache_root = state.config.asset_root.join("enterprise-plugins");
                    let pkg = state
                        .enterprise
                        .plugin_policy
                        .download_private_package(
                            &hub_cfg,
                            &plugin_key,
                            dl_path,
                            expected_sha,
                            &cache_root,
                        )
                        .await?;
                    (pkg.version, pkg.manifest, pkg.install_path, pkg.sha256)
                }
                "enterprise_mcp" => {
                    // Pathway 4: Synthesize intranet HTTP-MCP PluginDefinition
                    let synth = synthesize_enterprise_mcp_definition(&item)?;
                    let digest = botseat_core::sha256_hex(
                        serde_json::to_vec(&synth.manifest)
                            .unwrap_or_default()
                            .as_slice(),
                    );
                    (
                        synth.version,
                        synth.manifest,
                        format!("enterprise-mcp://{plugin_key}"),
                        digest,
                    )
                }
                _ => {
                    let ver = item
                        .version
                        .or(req.version)
                        .unwrap_or_else(|| "1.0.0".to_owned());
                    let man = json!({
                        "pluginKey": plugin_key,
                        "name": item.name.unwrap_or_else(|| plugin_key.clone()),
                        "version": ver,
                        "sourceOrigin": "builtin",
                        "canUninstall": true,
                    });
                    let digest = botseat_core::sha256_hex(
                        serde_json::to_vec(&man).unwrap_or_default().as_slice(),
                    );
                    (ver, man, format!("builtin://{plugin_key}"), digest)
                }
            }
        } else {
            if is_default_blocked_enterprise_plugin(&plugin_key) {
                return Err(ApiError::forbidden(
                    "enterprise_plugin_not_authorized",
                    format!(
                        "Default-blocked plugin '{plugin_key}' requires explicit Hub allowlist item"
                    ),
                ));
            }
            let ver = req.version.unwrap_or_else(|| "1.0.0".to_owned());
            let man = json!({
                "pluginKey": plugin_key,
                "version": ver,
                "sourceOrigin": "builtin",
                "canUninstall": true,
            });
            let digest =
                botseat_core::sha256_hex(serde_json::to_vec(&man).unwrap_or_default().as_slice());
            (ver, man, format!("builtin://{plugin_key}"), digest)
        }
    } else {
        // Personal mode: unrestricted local install
        let ver = req.version.unwrap_or_else(|| "1.0.0".to_owned());
        let man = json!({
            "pluginKey": plugin_key,
            "version": ver,
            "sourceOrigin": "personal",
            "canUninstall": true,
        });
        let digest =
            botseat_core::sha256_hex(serde_json::to_vec(&man).unwrap_or_default().as_slice());
        (ver, man, format!("personal://{plugin_key}"), digest)
    };

    let installed = repo
        .upsert_installation(&plugin_key, &version, &manifest, &install_path, &sha256)
        .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::PLUGIN_INSTALLED.to_owned(),
            entity_id: Some(plugin_key.clone()),
            payload: json!({
                "pluginKey": plugin_key,
                "version": version,
                "sha256": sha256,
            }),
        })
        .await;
    state.wakeup.notify();

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "installation": installed,
            "canUninstall": true,
        })),
    )
        .into_response())
}

/// `DELETE /api/plugins/{plugin_key}`
/// ALWAYS permitted even when plugin is revoked or Hub is unreachable (`canUninstall = true`).
pub async fn delete_uninstall_plugin(
    State(state): State<AppState>,
    Path(raw_key): Path<String>,
) -> ApiResult<Json<Value>> {
    let plugin_key = normalize_enterprise_plugin_key(&raw_key);
    let p_repo = botseat_db::Spec010PluginRepo::new(state.pool.clone());
    crate::plugins::lifecycle::cleanup_persistent_plugin_on_uninstall(&state, &p_repo, &plugin_key)
        .await;
    let repo = Spec011PluginRepo::new(state.pool.clone());
    let removed = repo.uninstall_plugin(&plugin_key).await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::PLUGIN_UNINSTALLED.to_owned(),
            entity_id: Some(plugin_key.clone()),
            payload: json!({ "pluginKey": plugin_key }),
        })
        .await;
    state.wakeup.notify();

    Ok(Json(
        json!({ "uninstalled": removed, "pluginKey": plugin_key }),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectPluginRequest {
    #[serde(default = "default_account_label")]
    pub account_label: String,
    #[serde(default)]
    pub config: Value,
    #[serde(default)]
    pub access_token: Option<String>,
}

fn default_account_label() -> String {
    "default".to_owned()
}

/// `POST /api/plugins/{plugin_key}/connections`
/// Stores personal token encrypted in instance-local `plugin_connections.secrets_enc`.
pub async fn post_connect_plugin(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(raw_key): Path<String>,
    Json(req): Json<ConnectPluginRequest>,
) -> ApiResult<Response> {
    let plugin_key = normalize_enterprise_plugin_key(&raw_key);
    let hub_cfg = state.config.plugin_hub_config();
    let repo = Spec011PluginRepo::new(state.pool.clone());

    if hub_cfg.is_enterprise {
        let was_installed = repo.get_installation(&plugin_key).await?.is_some();
        let _ = state
            .enterprise
            .plugin_policy
            .enforce_runtime_invocation(&hub_cfg, &auth.user_id, &plugin_key, was_installed)
            .await?;
    }

    let enc_secret = match req.access_token.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(tok) => Some(encrypt_secret(&state.config.auth_secret, tok.as_bytes())?),
        None => None,
    };

    // Server-side authoritative ownerUserId: never trust client-supplied owner claims (S8)
    let mut safe_config = if req.config.is_object() {
        req.config.clone()
    } else {
        json!({})
    };
    safe_config["ownerUserId"] = json!(auth.user_id);

    let conn = repo
        .upsert_connection(
            &plugin_key,
            req.account_label.trim(),
            &safe_config,
            enc_secret.as_deref(),
        )
        .await?;

    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::PLUGIN_CONNECTION_READY.to_owned(),
            entity_id: Some(conn.id.to_string()),
            payload: json!({ "pluginKey": plugin_key, "connectionId": conn.id }),
        })
        .await;
    state.wakeup.notify();

    Ok((StatusCode::CREATED, Json(json!({ "connection": conn }))).into_response())
}

/// `DELETE /api/plugins/connections/{id}`
/// Always allowed so employees can disconnect and remove their local credentials cleanly.
pub async fn delete_plugin_connection(
    State(state): State<AppState>,
    Path(connection_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    state.plugins.purge_connection_leases(connection_id);
    let spec010_repo = Spec010PluginRepo::new(state.pool.clone());
    let revoked_approvals = match spec010_repo
        .revoke_credential_approvals_for_connection(connection_id, "connection_deleted")
        .await
    {
        Ok(n) => n,
        Err(err) => {
            tracing::warn!(
                connection_id = %connection_id,
                error = %err,
                "Failed revoking credential approvals during enterprise connection deletion"
            );
            0
        }
    };
    let repo = Spec011PluginRepo::new(state.pool.clone());
    let deleted = repo.delete_connection(connection_id).await?;
    if deleted || revoked_approvals > 0 {
        state.wakeup.notify();
    }
    Ok(Json(
        json!({ "deleted": deleted, "connectionId": connection_id }),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvokePluginToolRequest {
    pub tool_name: String,
    #[serde(default)]
    pub arguments: Value,
    #[serde(default)]
    pub connection_id: Option<Uuid>,
    #[serde(default)]
    pub bot_id: Option<Uuid>,
    #[serde(default)]
    pub run_id: Option<Uuid>,
    #[serde(default)]
    pub call_id: Option<String>,
    #[serde(default)]
    pub research_readonly: bool,
}

/// `POST /api/plugins/{plugin_key}/invoke`
/// Enforces runtime enterprise policy (`403 enterprise_plugin_revoked` on revoked plugin)
/// and executes Pathway 4 intranet HTTP-MCP JSON-RPC calls with employee's encrypted token.
pub async fn post_invoke_plugin_tool(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(raw_key): Path<String>,
    Json(req): Json<InvokePluginToolRequest>,
) -> ApiResult<Json<Value>> {
    let plugin_key = normalize_enterprise_plugin_key(&raw_key);
    let hub_cfg = state.config.plugin_hub_config();
    let repo = Spec011PluginRepo::new(state.pool.clone());

    let inst = repo.get_installation(&plugin_key).await?;
    let was_installed = inst.is_some();

    let allowed_item = state
        .enterprise
        .plugin_policy
        .enforce_runtime_invocation(&hub_cfg, &auth.user_id, &plugin_key, was_installed)
        .await?;

    let conns = repo.list_connections(Some(&plugin_key)).await?;
    let ready_conns: Vec<_> = conns
        .iter()
        .filter(|c| {
            c.status == botseat_core::enums::PluginConnectionStatus::Ready
                && crate::plugins::connection_visible_to(c, &auth)
        })
        .collect();
    let active_conn = if let Some(cid) = req.connection_id {
        ready_conns.iter().copied().find(|c| c.id == cid)
    } else {
        ready_conns.first().copied()
    };

    let call_id = req
        .call_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("call-{}", new_uuid_v7()));

    // Spec 017 (S1): Enterprise `/api/plugins/{plugin_key}/invoke` MUST route storage plugins and
    // storage/legacy-webdav tool calls through the unified default-deny StorageExecutionService.
    let s10_repo = botseat_db::Spec010PluginRepo::new(state.pool.clone());
    if crate::plugins::storage_service::is_storage_invocation(
        &s10_repo,
        &plugin_key,
        &req.tool_name,
    )
    .await
    {
        let target_conn = if let Some(cid) = req.connection_id {
            ready_conns
                .iter()
                .copied()
                .find(|c| c.id == cid)
                .ok_or_else(|| {
                    ApiError::not_found(
                        "plugin_connection_unavailable",
                        format!(
                            "No ready connection '{cid}' found for storage plugin '{plugin_key}'"
                        ),
                    )
                })?
        } else if ready_conns.len() == 1 {
            ready_conns[0]
        } else if ready_conns.is_empty() {
            return Err(ApiError::not_found(
                "plugin_connection_unavailable",
                format!("No ready connection found for storage plugin '{plugin_key}'"),
            ));
        } else {
            return Err(ApiError::conflict(
                "ambiguous_plugin_connection",
                format!(
                    "Multiple ready connections exist for storage plugin '{plugin_key}'; supply explicit connectionId"
                ),
            ));
        };

        let out = crate::plugins::storage_service::execute_bot_storage_tool(
            &state,
            crate::plugins::storage_service::BotStorageToolCall {
                auth_user_id: &auth.user_id,
                space_type: auth.space_type,
                enterprise_id: auth.enterprise_id.clone(),
                connection_id: target_conn.id,
                tool_name: &req.tool_name,
                arguments: &req.arguments,
                call_id: &call_id,
                bot_id: req.bot_id,
                run_id: req.run_id,
                claimed_research_readonly: req.research_readonly,
                approval_already_consumed: false,
            },
        )
        .await?;
        return Ok(Json(out));
    }

    // Pathway 4: If enterprise intranet HTTP-MCP, invoke real HTTP JSON-RPC endpoint!
    if let Some(ref item) = allowed_item
        && item.source_origin == "enterprise_mcp"
        && let Some(ref mcp) = item.mcp_config
    {
        let personal_token = if let Some(conn) = active_conn
            && let Some(ref enc) = conn.secrets_enc
        {
            decrypt_secret(&state.config.auth_secret, enc)
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
        } else {
            None
        };

        let result = call_enterprise_mcp_jsonrpc(
            &mcp.endpoint,
            &mcp.headers,
            personal_token.as_deref(),
            "tools/call",
            json!({
                "name": req.tool_name,
                "arguments": req.arguments,
            }),
        )
        .await;

        match result {
            Ok(val) => {
                repo.record_invocation(
                    &call_id,
                    active_conn.map(|c| c.id),
                    req.bot_id,
                    req.run_id,
                    &req.tool_name,
                    "completed",
                    None,
                )
                .await?;
                return Ok(Json(json!({
                    "callId": call_id,
                    "pluginKey": plugin_key,
                    "transport": "enterprise_mcp_http",
                    "result": val,
                })));
            }
            Err(err) => {
                repo.record_invocation(
                    &call_id,
                    active_conn.map(|c| c.id),
                    req.bot_id,
                    req.run_id,
                    &req.tool_name,
                    "failed",
                    Some(err.message()),
                )
                .await?;
                return Err(ApiError::from(err));
            }
        }
    }

    // Non-MCP plugins do not have an in-process execution host mounted yet (`P1-4`):
    // NEVER return a fake `"status": "completed"` stub; record `failed` and return 501.
    let err_msg = format!(
        "No runtime execution host is mounted for non-MCP plugin '{plugin_key}' (tool '{}')",
        req.tool_name
    );
    repo.record_invocation(
        &call_id,
        active_conn.map(|c| c.id),
        req.bot_id,
        req.run_id,
        &req.tool_name,
        "failed",
        Some(&err_msg),
    )
    .await?;

    Err(ApiError::custom(
        StatusCode::NOT_IMPLEMENTED,
        "plugin_runtime_unavailable",
        err_msg,
        false,
    ))
}

/// `POST /api/plugins/custom-mcp`
/// Blocked in enterprise mode with `403 enterprise_custom_mcp_blocked` unless Hub policy allows.
pub async fn post_add_custom_mcp(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(payload): Json<Value>,
) -> ApiResult<Response> {
    let policy = state
        .enterprise
        .plugin_policy
        .get_effective_policy(&state.config.plugin_hub_config(), &auth.user_id, false)
        .await;
    policy.check_custom_mcp_allowed()?;

    let key = payload
        .get("pluginKey")
        .or_else(|| payload.get("name"))
        .and_then(Value::as_str)
        .map(normalize_enterprise_plugin_key)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::bad_request("invalid_request", "Missing pluginKey or name"))?;

    let repo = Spec011PluginRepo::new(state.pool.clone());
    let digest =
        botseat_core::sha256_hex(serde_json::to_vec(&payload).unwrap_or_default().as_slice());
    let inst = repo
        .upsert_installation(
            &key,
            "1.0.0",
            &payload,
            &format!("custom-mcp://{key}"),
            &digest,
        )
        .await?;

    Ok((StatusCode::CREATED, Json(json!({ "installation": inst }))).into_response())
}

/// `POST /api/plugins/sources`
/// Blocked in enterprise mode with `403 enterprise_plugin_source_blocked` unless Hub policy allows.
pub async fn post_add_plugin_source(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(payload): Json<Value>,
) -> ApiResult<Response> {
    let policy = state
        .enterprise
        .plugin_policy
        .get_effective_policy(&state.config.plugin_hub_config(), &auth.user_id, false)
        .await;
    policy.check_custom_plugin_source_allowed()?;

    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("custom-source");
    let url = payload
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("invalid_request", "Missing plugin source url"))?;
    let id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO plugin_sources (id, name, kind, url, enabled, created_at, updated_at)
        VALUES ($1, $2, 'custom', $3, true, now(), now())
        "#,
    )
    .bind(id)
    .bind(name)
    .bind(url)
    .execute(&state.pool)
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({ "id": id, "name": name, "url": url })),
    )
        .into_response())
}
