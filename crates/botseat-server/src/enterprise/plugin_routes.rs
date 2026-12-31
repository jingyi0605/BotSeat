//! Enterprise Plugin Center HTTP routes (`FP-082`):
//! - Personal mode: zero Hub calls, unrestricted local catalog/MCP/sources
//! - Enterprise mode: Default-Deny Hub policy, uncached real-time `install-check`,
//!   Pathway 3 private `.zip` SHA-256 verified download, Pathway 4 intranet HTTP-MCP synthesis
//!   & execution with instance-local encrypted personal credentials, runtime revocation (`403 enterprise_plugin_revoked`),
//!   and always-allowed uninstall/disconnect (`canUninstall = true`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use botseat_core::CoreError;
use botseat_core::enterprise::{
    EnterprisePluginPolicyStatus, is_default_blocked_enterprise_plugin,
    normalize_enterprise_plugin_key,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{NewEvent, PluginConnection, PluginInstallation};
use botseat_db::{
    EventLogRepo, Spec010PluginRepo, Spec011PluginRepo, decrypt_secret, encrypt_secret,
};
use botseat_plugins::connectors::dispatcher::dispatch_builtin_connector_tool;
use botseat_plugins::connectors::{
    NotificationChannelKind, find_builtin_manifest, inject_observed_peers,
};
use botseat_plugins::manifest::{
    ConnectorAuth, ConnectorTransport, PluginConnectorDef, PluginManifest,
};
use botseat_plugins::mcp_client::{
    DEFAULT_HTTP_MCP_TIMEOUT, HttpMcpClient, McpCallResult, McpTransport, StdioMcpClient,
    build_persistent_connector_spec, is_enterprise_whitelisted_persistent_connector,
    parse_mcp_call_json_content,
};
use botseat_plugins::package_cache::{
    build_template_vars_with_defaults, resolve_stdio_connector_launch_with_manifest,
    substitute_template,
};
use botseat_plugins::redactor::redact_text;
use botseat_plugins::{
    SupervisedConnectorTransport, call_enterprise_mcp_jsonrpc, default_builtin_plugin_catalog,
    extract_and_verify_private_zip_bytes, has_enterprise_stdio_config_override,
    is_verified_enterprise_custom_installation,
};
use chrono::Utc;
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
        if matches!(item.source_origin.as_str(), "enterprise_mcp" | "online_mcp") {
            if let Ok(synth_manifest) = botseat_plugins::synthesize_enterprise_plugin_manifest(item)
            {
                let mut val = serde_json::to_value(item).unwrap_or_else(|_| json!({}));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("canUninstall".to_owned(), Value::Bool(true));
                    obj.insert(
                        "manifest".to_owned(),
                        serde_json::to_value(&synth_manifest).unwrap_or_else(|_| json!({})),
                    );
                }
                plugins.push(val);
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
    AxumPath(raw_key): AxumPath<String>,
    body: Option<Json<InstallPluginRequest>>,
) -> ApiResult<Response> {
    let req = body.map(|b| b.0).unwrap_or_default();
    let plugin_key = normalize_enterprise_plugin_key(&raw_key);
    let hub_cfg = state.config.plugin_hub_config();
    let repo = Spec011PluginRepo::new(state.pool.clone());

    let (version, manifest, install_path, sha256, archive_bytes) = if hub_cfg.is_enterprise {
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
            // Spec 014 (R1 #6): Converge `enterprise_mcp` / `online_mcp` / `online_package` onto the
            // unified Spec 010 installer so connections, encrypted `sharedHeaders`, and `ready` auto-probe
            // behave identically on both `/api/plugins/install` and `/api/plugins/{key}/install`.
            if matches!(
                item.source_origin.as_str(),
                "enterprise_mcp" | "online_mcp" | "online_package"
            ) {
                let (status, Json(mut body_val)) =
                    crate::plugins::lifecycle::install_plugin_with_archive(
                        state,
                        auth,
                        crate::plugins::lifecycle::InstallPluginRequest {
                            plugin_key: Some(plugin_key),
                            manifest: None,
                            source_id: None,
                        },
                        None,
                    )
                    .await?;
                if let Some(obj) = body_val.as_object_mut() {
                    obj.insert("canUninstall".to_owned(), Value::Bool(true));
                }
                return Ok((status, Json(body_val)).into_response());
            }

            match item.source_origin.as_str() {
                "enterprise_custom" => {
                    // Pathway 3 private package: Download `.zip` with strict SHA-256 + path traversal guard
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
                            &auth.user_id,
                            &plugin_key,
                            dl_path,
                            expected_sha,
                            &cache_root,
                        )
                        .await?;
                    let stamped_manifest = stamp_enterprise_custom_manifest(pkg.manifest);
                    (
                        pkg.version,
                        stamped_manifest,
                        pkg.install_path,
                        pkg.sha256,
                        Some(pkg.archive_bytes),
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
                    (ver, man, format!("builtin://{plugin_key}"), digest, None)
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
            (ver, man, format!("builtin://{plugin_key}"), digest, None)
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
        (ver, man, format!("personal://{plugin_key}"), digest, None)
    };

    let installed = repo
        .upsert_installation(&plugin_key, &version, &manifest, &install_path, &sha256)
        .await?;
    if let Some(archive) = archive_bytes {
        let s10_repo = Spec010PluginRepo::new(state.pool.clone());
        s10_repo
            .set_installation_package_archive(&plugin_key, Some(archive.as_slice()))
            .await?;
    }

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
    AxumPath(raw_key): AxumPath<String>,
) -> ApiResult<Json<Value>> {
    let plugin_key = normalize_enterprise_plugin_key(&raw_key);
    let p_repo = Spec010PluginRepo::new(state.pool.clone());
    crate::plugins::lifecycle::cleanup_persistent_plugin_on_uninstall(&state, &p_repo, &plugin_key)
        .await;
    let repo = Spec011PluginRepo::new(state.pool.clone());
    if let Ok(Some(inst)) = repo.get_installation(&plugin_key).await {
        let _ = state
            .connector_supervisor
            .stop(&inst.id.to_string(), &plugin_key)
            .await;
    }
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
    pub values: Option<Value>,
    #[serde(default)]
    pub secrets: Option<Value>,
    #[serde(default)]
    pub access_token: Option<String>,
}

fn default_account_label() -> String {
    "default".to_owned()
}

/// `POST /api/plugins/{plugin_key}/connections`
/// Stores personal credentials encrypted in instance-local `plugin_connections.secrets_enc`.
pub async fn post_connect_plugin(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(raw_key): AxumPath<String>,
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

    let enc_secret = encode_enterprise_connection_secrets(
        &state.config.auth_secret,
        req.secrets.as_ref(),
        req.access_token.as_deref(),
    )?;

    // Server-side authoritative ownerUserId: never trust client-supplied owner claims (S8)
    let mut safe_config = if req.config.is_object() {
        req.config.clone()
    } else {
        json!({})
    };
    if let Some(Value::Object(extra_vals)) = req.values {
        let vals_obj = safe_config
            .as_object_mut()
            .unwrap()
            .entry("values".to_owned())
            .or_insert_with(|| json!({}));
        if !vals_obj.is_object() {
            *vals_obj = json!({});
        }
        let target = vals_obj.as_object_mut().unwrap();
        for (k, v) in extra_vals {
            target.insert(k, v);
        }
    }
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
    AxumPath(connection_id): AxumPath<Uuid>,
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
/// and executes Pathway 4 intranet HTTP-MCP, Pathway 3 private/stdio plugin packages,
/// and built-in native connectors with instance-local encrypted employee credentials.
pub async fn post_invoke_plugin_tool(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    AxumPath(raw_key): AxumPath<String>,
    Json(req): Json<InvokePluginToolRequest>,
) -> ApiResult<Json<Value>> {
    let plugin_key = normalize_enterprise_plugin_key(&raw_key);
    let hub_cfg = state.config.plugin_hub_config();
    let repo = Spec011PluginRepo::new(state.pool.clone());

    let mut inst = repo.get_installation(&plugin_key).await?;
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
        let found = ready_conns.iter().copied().find(|c| c.id == cid);
        if found.is_none() {
            return Err(ApiError::not_found(
                "plugin_connection_unavailable",
                format!("No ready connection '{cid}' found for plugin '{plugin_key}'"),
            ));
        }
        found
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
    let s10_repo = Spec010PluginRepo::new(state.pool.clone());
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

    let (secrets_json, personal_token) =
        decrypt_enterprise_connection_secrets(&state.config.auth_secret, active_conn);

    // Pathway 4: If enterprise intranet HTTP-MCP, invoke real HTTP JSON-RPC endpoint!
    if let Some(ref item) = allowed_item
        && item.source_origin == "enterprise_mcp"
        && let Some(ref mcp) = item.mcp_config
    {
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
                let safe_msg = redact_enterprise_error(err.message(), &secrets_json);
                repo.record_invocation(
                    &call_id,
                    active_conn.map(|c| c.id),
                    req.bot_id,
                    req.run_id,
                    &req.tool_name,
                    "failed",
                    Some(&safe_msg),
                )
                .await?;
                return Err(redacted_api_error(&err, safe_msg));
            }
        }
    }

    // Pathway 3 (`enterprise_custom`): verify on-disk digest matches Hub's authoritative `packageSha256`
    // and auto-refresh/re-materialize from verified archive or Hub if missing/updated (fail-closed on tamper).
    let mut verified_enterprise_custom = false;
    if let Some(ref item) = allowed_item
        && matches!(
            item.source_origin.as_str(),
            "enterprise_custom" | "online_package"
        )
    {
        match ensure_enterprise_custom_package_verified(
            &state,
            &repo,
            &s10_repo,
            &hub_cfg,
            &auth.user_id,
            &plugin_key,
            item.package_download_path.as_deref(),
            item.package_sha256.as_deref(),
            inst.take(),
        )
        .await
        {
            Ok(verified_inst) => {
                inst = Some(verified_inst);
                verified_enterprise_custom = true;
            }
            Err(err) => {
                let safe_msg = redact_enterprise_error(err.message(), &secrets_json);
                repo.record_invocation(
                    &call_id,
                    active_conn.map(|c| c.id),
                    req.bot_id,
                    req.run_id,
                    &req.tool_name,
                    "failed",
                    Some(&safe_msg),
                )
                .await?;
                return Err(redacted_api_error(&err, safe_msg));
            }
        }
    }

    let builtin_key = resolve_builtin_connector_key(&plugin_key);
    let (manifest, conn_def) = resolve_manifest_and_connector_def(builtin_key, inst.as_ref());
    let conn_config = active_conn
        .map(|c| c.config.clone())
        .unwrap_or_else(|| json!({}));

    // In Enterprise space, mutable connection configs MUST NEVER override stdio launch parameters
    // (`command`, `args`, `cwd`, `persistentState`); stdio specs may only come from verified manifests.
    if hub_cfg.is_enterprise && has_enterprise_stdio_config_override(&conn_config) {
        let err_msg = "Enterprise space forbids overriding stdio command/args/cwd/persistentState via connection configuration";
        repo.record_invocation(
            &call_id,
            active_conn.map(|c| c.id),
            req.bot_id,
            req.run_id,
            &req.tool_name,
            "failed",
            Some(err_msg),
        )
        .await?;
        return Err(ApiError::forbidden("enterprise_stdio_forbidden", err_msg));
    }
    let plugin_root =
        resolve_enterprise_package_root(&state, &s10_repo, &plugin_key, inst.as_ref()).await;
    let runtime_env = crate::plugins::resolve_plugin_runtime_env(&state, manifest.as_ref()).await?;
    let safe_args =
        botseat_core::chat::degrade_recognized_mcp_tool_args(&req.tool_name, &req.arguments);

    // Route 1: Persistent supervised stdio connector (`persistentState: true`, e.g. `whatsapp`
    // or Hub-admitted verified `enterprise_custom` persistent stdio package).
    let supervisor_conn_id = active_conn
        .map(|c| c.id)
        .or_else(|| inst.as_ref().map(|i| i.id))
        .unwrap_or_else(new_uuid_v7);
    if let Some(mut spec) = build_persistent_connector_spec(
        supervisor_conn_id,
        &plugin_key,
        &conn_config,
        conn_def.as_ref(),
    ) {
        let allowed_in_enterprise = !hub_cfg.is_enterprise
            || is_enterprise_whitelisted_persistent_connector(&plugin_key, &spec.command)
            || verified_enterprise_custom;
        if !allowed_in_enterprise {
            let err_msg = "Enterprise space strictly forbids executing non-whitelisted persistent stdio MCP subprocesses";
            repo.record_invocation(
                &call_id,
                active_conn.map(|c| c.id),
                req.bot_id,
                req.run_id,
                &req.tool_name,
                "failed",
                Some(err_msg),
            )
            .await?;
            return Err(ApiError::forbidden("enterprise_stdio_forbidden", err_msg));
        }

        // NEVER pass decrypted secrets into `PersistentConnectorSpec` (persisted in `supervisor.json`).
        let empty_secrets = json!({});
        let vars = build_template_vars_with_defaults(
            plugin_root.as_deref(),
            &conn_config,
            conn_def.as_ref(),
            manifest.as_ref(),
            &empty_secrets,
        );
        spec.command = substitute_template(&spec.command, &vars);
        spec.args = spec
            .args
            .into_iter()
            .map(|a| substitute_template(&a, &vars))
            .collect();
        if let Some(ref root) = plugin_root {
            spec.env
                .insert("BOTSEAT_PLUGIN_ROOT".to_owned(), root.display().to_string());
        }
        for (k, v) in &runtime_env {
            spec.env.insert(k.clone(), v.clone());
        }

        let timeout = if matches!(req.tool_name.as_str(), "send_file" | "backfill_history") {
            Duration::from_secs(130)
        } else {
            Duration::from_secs(50)
        };
        let transport = SupervisedConnectorTransport::new(
            Arc::clone(&state.connector_supervisor),
            spec,
            timeout,
        );
        return finalize_mcp_invocation(
            &repo,
            &call_id,
            &plugin_key,
            "stdio_persistent",
            active_conn.map(|c| c.id),
            req.bot_id,
            req.run_id,
            &req.tool_name,
            &secrets_json,
            transport
                .call_tool_with_timeout(&req.tool_name, safe_args, timeout)
                .await
                .map_err(|e| e.to_core_error()),
        )
        .await;
    }

    // Route 2: HTTP MCP connector declared in plugin manifest or connection config
    // (e.g. built-in HTTP MCP like `github`/`notion`/`dsh-web` or private `.zip` with `transport: "http"`).
    if let Some(http_client) = resolve_http_mcp_client(
        &conn_config,
        conn_def.as_ref(),
        manifest.as_ref(),
        &secrets_json,
    )? {
        return finalize_mcp_invocation(
            &repo,
            &call_id,
            &plugin_key,
            "mcp_http",
            active_conn.map(|c| c.id),
            req.bot_id,
            req.run_id,
            &req.tool_name,
            &secrets_json,
            http_client
                .call_tool(&req.tool_name, safe_args)
                .await
                .map_err(|e| e.to_core_error()),
        )
        .await;
    }

    // Route 3: One-shot stdio MCP connector (Pathway 3 Hub-admitted `enterprise_custom` `.zip`
    // packages or personal-mode stdio packages).
    let explicit_cmd = conn_config
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let skip_stdio_for_builtin =
        builtin_key.is_some() && explicit_cmd.is_none_or(|c| c == "botseat-connector");
    if !skip_stdio_for_builtin
        && let Some(launch) = resolve_stdio_connector_launch_with_manifest(
            &conn_config,
            conn_def.as_ref(),
            manifest.as_ref(),
            &secrets_json,
            plugin_root.as_deref(),
            &runtime_env,
        )
        && launch.command != "botseat-connector"
    {
        if hub_cfg.is_enterprise && !verified_enterprise_custom {
            let err_msg = "Enterprise space strictly forbids executing local stdio MCP subprocesses unless admitted as a verified enterprise private package";
            repo.record_invocation(
                &call_id,
                active_conn.map(|c| c.id),
                req.bot_id,
                req.run_id,
                &req.tool_name,
                "failed",
                Some(err_msg),
            )
            .await?;
            return Err(ApiError::forbidden("enterprise_stdio_forbidden", err_msg));
        }

        let client = StdioMcpClient::new(
            launch.command,
            launch.args,
            launch.env,
            DEFAULT_HTTP_MCP_TIMEOUT,
        )
        .with_cwd(launch.cwd);
        return finalize_mcp_invocation(
            &repo,
            &call_id,
            &plugin_key,
            "stdio",
            active_conn.map(|c| c.id),
            req.bot_id,
            req.run_id,
            &req.tool_name,
            &secrets_json,
            client
                .call_tool(&req.tool_name, safe_args)
                .await
                .map_err(|e| e.to_core_error()),
        )
        .await;
    }

    // Route 4: Built-in native connector dispatcher (reuses `dispatch_builtin_connector_tool`).
    if let Some(resolved_builtin) = builtin_key {
        let raw_values = extract_builtin_values(&conn_config);
        let enriched_values =
            if matches!(resolved_builtin, "wechat" | "feishu-bot" | "dingtalk-bot")
                && matches!(
                    req.tool_name.as_str(),
                    "list_peers" | "connection_status" | "deliver_notification"
                )
            {
                if let Some(conn) = active_conn {
                    let rows = s10_repo
                        .list_external_chat_peers(conn.id)
                        .await
                        .map_err(|e| ApiError::from(e.to_core_error()))?;
                    inject_observed_peers(&raw_values, resolved_builtin, &rows, Utc::now())
                } else {
                    raw_values
                }
            } else if resolved_builtin == "email" {
                let mut out = if raw_values.is_object() {
                    raw_values
                } else {
                    json!({})
                };
                if let Some(conn) = active_conn
                    && let Some(obj) = out.as_object_mut()
                {
                    obj.insert(
                        "BOTSEAT_PLUGIN_ACCOUNT_ID".to_owned(),
                        json!(conn.id.to_string()),
                    );
                }
                out
            } else {
                raw_values
            };

        match dispatch_builtin_connector_tool(
            resolved_builtin,
            &req.tool_name,
            &req.arguments,
            &enriched_values,
            &secrets_json,
        )
        .await
        {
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
                    "transport": "builtin",
                    "result": val,
                })));
            }
            Err(err) => {
                let safe_msg = redact_enterprise_error(err.message(), &secrets_json);
                repo.record_invocation(
                    &call_id,
                    active_conn.map(|c| c.id),
                    req.bot_id,
                    req.run_id,
                    &req.tool_name,
                    "failed",
                    Some(&safe_msg),
                )
                .await?;
                if err.code() == "connector_runtime_unavailable" {
                    return Err(ApiError::custom(
                        StatusCode::NOT_IMPLEMENTED,
                        "connector_runtime_unavailable",
                        safe_msg,
                        false,
                    ));
                }
                return Err(redacted_api_error(&err, safe_msg));
            }
        }
    }

    // Route 5: Non-MCP plugins without any mounted execution host (e.g. skill/instructions-only
    // private `.zip` packages): NEVER return a fake `"status": "completed"` stub; record `failed`
    // and return 501 `plugin_runtime_unavailable`.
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

// ============================================================================
// Spec 011.2 Enterprise Non-MCP Runtime Helpers
// ============================================================================

fn stamp_enterprise_custom_manifest(mut manifest: Value) -> Value {
    if !manifest.is_object() {
        manifest = json!({});
    }
    if let Some(obj) = manifest.as_object_mut() {
        obj.insert(
            "sourceOrigin".to_owned(),
            Value::String("enterprise_custom".to_owned()),
        );
        obj.insert("canUninstall".to_owned(), Value::Bool(true));
    }
    manifest
}

fn encode_enterprise_connection_secrets(
    auth_secret: &[u8],
    secrets: Option<&Value>,
    access_token: Option<&str>,
) -> ApiResult<Option<Vec<u8>>> {
    let trimmed_tok = access_token.map(str::trim).filter(|s| !s.is_empty());
    let mut obj = match secrets {
        Some(Value::Object(map)) => map.clone(),
        _ => serde_json::Map::new(),
    };
    if let Some(tok) = trimmed_tok {
        obj.insert("accessToken".to_owned(), Value::String(tok.to_owned()));
        obj.entry("token".to_owned())
            .or_insert_with(|| Value::String(tok.to_owned()));
    }
    if obj.is_empty() {
        return Ok(None);
    }
    let bytes = serde_json::to_vec(&Value::Object(obj)).map_err(|e| {
        ApiError::bad_request(
            "invalid_secrets",
            format!("Failed encoding plugin secrets: {e}"),
        )
    })?;
    Ok(Some(encrypt_secret(auth_secret, &bytes)?))
}

fn decrypt_enterprise_connection_secrets(
    auth_secret: &[u8],
    conn: Option<&PluginConnection>,
) -> (Value, Option<String>) {
    let Some(enc) = conn.and_then(|c| c.secrets_enc.as_deref()) else {
        return (json!({}), None);
    };
    let Ok(plain) = decrypt_secret(auth_secret, enc) else {
        return (json!({}), None);
    };
    if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&plain) {
        let tok = map
            .get("accessToken")
            .or_else(|| map.get("token"))
            .or_else(|| map.get("API_TOKEN"))
            .or_else(|| map.get("GITHUB_TOKEN"))
            .or_else(|| map.get("access_token"))
            .or_else(|| map.get("oauth").and_then(|o| o.get("access_token")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        return (Value::Object(map), tok);
    }
    if let Ok(raw) = String::from_utf8(plain) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return (
                json!({
                    "token": trimmed,
                    "accessToken": trimmed,
                    "access_token": trimmed,
                }),
                Some(trimmed.to_owned()),
            );
        }
    }
    (json!({}), None)
}

fn collect_secret_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.len() >= 4 {
                out.push(trimmed.to_owned());
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_secret_strings(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_secret_strings(v, out);
            }
        }
        _ => {}
    }
}

fn redact_enterprise_error(message: &str, secrets: &Value) -> String {
    let mut vals = Vec::new();
    collect_secret_strings(secrets, &mut vals);
    if vals.is_empty() {
        message.to_owned()
    } else {
        let refs: Vec<&str> = vals.iter().map(String::as_str).collect();
        redact_text(message, &refs)
    }
}

fn redacted_api_error(err: &CoreError, safe_msg: String) -> ApiError {
    let status =
        StatusCode::from_u16(err.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let env = err.to_envelope();
    ApiError::custom(status, env.error.code, safe_msg, env.error.retryable)
}

fn resolve_builtin_connector_key(plugin_key: &str) -> Option<&'static str> {
    if NotificationChannelKind::from_plugin_key(plugin_key).is_some() {
        return match plugin_key {
            "bark-notify" => Some("bark-notify"),
            "gotify-notify" => Some("gotify-notify"),
            "ntfy-notify" => Some("ntfy-notify"),
            "pushplus-notify" => Some("pushplus-notify"),
            "serverchan-notify" => Some("serverchan-notify"),
            "smtp-notify" => Some("smtp-notify"),
            "telegram-notify" => Some("telegram-notify"),
            "discord-notify" => Some("discord-notify"),
            "wecom-notify" => Some("wecom-notify"),
            "feishu-notify" => Some("feishu-notify"),
            "dingtalk-notify" => Some("dingtalk-notify"),
            _ => None,
        };
    }
    match plugin_key {
        "feishu" | "feishu-bot" => Some("feishu-bot"),
        "dingtalk" | "dingtalk-bot" => Some("dingtalk-bot"),
        "wechat" => Some("wechat"),
        "email" => Some("email"),
        "webdav-nas" => Some("webdav-nas"),
        "siyuan" => Some("siyuan"),
        "home-assistant" => Some("home-assistant"),
        "codex-host" => Some("codex-host"),
        "amap" => Some("amap"),
        "openstreetmap" => Some("openstreetmap"),
        "bitwarden" => Some("bitwarden"),
        "1password" => Some("1password"),
        "t3-code" => Some("t3-code"),
        _ => None,
    }
}

fn extract_builtin_values(conn_config: &Value) -> Value {
    if let Some(vals) = conn_config.get("values")
        && vals.is_object()
    {
        return vals.clone();
    }
    if conn_config.is_object() {
        return conn_config.clone();
    }
    json!({})
}

fn extract_connector_def_from_raw_manifest(manifest_val: &Value) -> Option<PluginConnectorDef> {
    if let Some(first_conn) = manifest_val
        .get("connections")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
    {
        if let Ok(def) = serde_json::from_value::<PluginConnectorDef>(first_conn.clone()) {
            return Some(def);
        }
        return parse_lightweight_connector_def(first_conn);
    }
    parse_lightweight_connector_def(manifest_val)
}

fn parse_lightweight_connector_def(obj: &Value) -> Option<PluginConnectorDef> {
    let command = obj
        .get("command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let endpoint = obj
        .get("endpoint")
        .or_else(|| obj.get("url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if command.is_none() && endpoint.is_none() {
        return None;
    }
    let transport = match obj
        .get("transport")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("http") => ConnectorTransport::Http,
        Some("stdio") => ConnectorTransport::Stdio,
        Some("builtin") => ConnectorTransport::Builtin,
        _ if command.is_some() => ConnectorTransport::Stdio,
        _ => ConnectorTransport::Http,
    };
    let auth = match obj
        .get("auth")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("token") => ConnectorAuth::Token,
        Some("oauth") => ConnectorAuth::Oauth,
        _ => ConnectorAuth::None,
    };
    let args = obj
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let cwd = obj
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut env = BTreeMap::new();
    if let Some(map) = obj.get("env").and_then(Value::as_object) {
        for (k, v) in map {
            if let Some(s) = v.as_str() {
                env.insert(k.clone(), s.to_owned());
            }
        }
    }
    let persistent_state = obj
        .get("persistentState")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let id = obj
        .get("id")
        .or_else(|| obj.get("key"))
        .and_then(Value::as_str)
        .unwrap_or("default")
        .to_owned();

    Some(PluginConnectorDef {
        id,
        transport,
        auth,
        oauth: obj
            .get("oauth")
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        endpoint,
        headers: obj
            .get("headers")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default(),
        command,
        args,
        cwd,
        env,
        tools: Vec::new(),
        events: None,
        drafts: None,
        notifications: None,
        messaging: None,
        device_link: None,
        work_tracking: None,
        storage: None,
        setup: None,
        persistent_state,
    })
}

fn resolve_manifest_and_connector_def(
    builtin_key: Option<&str>,
    inst: Option<&PluginInstallation>,
) -> (Option<PluginManifest>, Option<PluginConnectorDef>) {
    if let Some(inst_row) = inst {
        if let Ok(m) = serde_json::from_value::<PluginManifest>(inst_row.manifest.clone()) {
            let conn = m.connections.first().cloned();
            if conn.is_some() {
                return (Some(m), conn);
            }
        }
        if let Some(raw_conn) = extract_connector_def_from_raw_manifest(&inst_row.manifest) {
            return (None, Some(raw_conn));
        }
    }
    if let Some(bk) = builtin_key
        && let Some(m) = find_builtin_manifest(bk)
    {
        let conn = m.connections.first().cloned();
        return (Some(m), conn);
    }
    if let Some(inst_row) = inst
        && let Some(m) = find_builtin_manifest(&inst_row.plugin_key)
    {
        let conn = m.connections.first().cloned();
        return (Some(m), conn);
    }
    (None, None)
}

async fn resolve_enterprise_package_root(
    state: &AppState,
    s10_repo: &Spec010PluginRepo,
    plugin_key: &str,
    inst: Option<&PluginInstallation>,
) -> Option<PathBuf> {
    if let Some(inst_row) = inst {
        let p = PathBuf::from(&inst_row.install_path);
        if p.is_absolute() && p.is_dir() {
            return Some(p);
        }
    }
    crate::plugins::resolve_installed_package_root(state, s10_repo, plugin_key).await
}

#[allow(clippy::too_many_arguments)]
async fn ensure_enterprise_custom_package_verified(
    state: &AppState,
    repo: &Spec011PluginRepo,
    s10_repo: &Spec010PluginRepo,
    hub_cfg: &botseat_plugins::EnterprisePluginHubConfig,
    member_id: &str,
    plugin_key: &str,
    package_download_path: Option<&str>,
    expected_sha256: Option<&str>,
    existing_inst: Option<PluginInstallation>,
) -> Result<PluginInstallation, CoreError> {
    let cache_root = state.config.asset_root.join("enterprise-plugins");

    if let Some(ref inst) = existing_inst {
        let required_sha = expected_sha256
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&inst.sha256);
        let sha_matches = inst.sha256.eq_ignore_ascii_case(required_sha);
        if sha_matches
            && is_verified_enterprise_custom_installation(
                &inst.install_path,
                &inst.manifest,
                required_sha,
            )
        {
            return Ok(inst.clone());
        }
        // If DB sha matches Hub's expected sha but on-disk dir was cleared, try verified re-materialization from DB archive.
        if sha_matches
            && let Ok(Some(archive)) = s10_repo.get_installation_package_archive(plugin_key).await
            && let Ok(mat) = extract_and_verify_private_zip_bytes(
                plugin_key,
                &archive,
                required_sha,
                &cache_root,
            )
        {
            let stamped = stamp_enterprise_custom_manifest(mat.manifest);
            let updated = repo
                .upsert_installation(
                    plugin_key,
                    &mat.version,
                    &stamped,
                    &mat.install_path,
                    &mat.sha256,
                )
                .await
                .map_err(|e| e.to_core_error())?;
            return Ok(updated);
        }
    }

    // Re-download & verify from Hub when missing, cache cleared, or Hub rotated `packageSha256`.
    if let (Some(dl_path), Some(expected_sha)) = (
        package_download_path.filter(|s| !s.trim().is_empty()),
        expected_sha256.filter(|s| !s.trim().is_empty()),
    ) {
        let pkg = state
            .enterprise
            .plugin_policy
            .download_private_package(
                hub_cfg,
                member_id,
                plugin_key,
                dl_path,
                expected_sha,
                &cache_root,
            )
            .await?;
        let stamped = stamp_enterprise_custom_manifest(pkg.manifest);
        let updated = repo
            .upsert_installation(
                plugin_key,
                &pkg.version,
                &stamped,
                &pkg.install_path,
                &pkg.sha256,
            )
            .await
            .map_err(|e| e.to_core_error())?;
        s10_repo
            .set_installation_package_archive(plugin_key, Some(pkg.archive_bytes.as_slice()))
            .await
            .map_err(|e| e.to_core_error())?;
        return Ok(updated);
    }

    // Fail-closed: if integrity verification and recovery did not succeed above, never allow execution.
    if existing_inst.is_none() {
        return Err(CoreError::not_found(
            "plugin_not_installed",
            format!("Enterprise private plugin '{plugin_key}' is not installed"),
        ));
    }
    Err(CoreError::validation(
        "plugin_package_sha256_mismatch",
        format!(
            "Enterprise private plugin '{plugin_key}' failed SHA-256 integrity verification against Hub digest"
        ),
    ))
}

fn resolve_http_mcp_client(
    conn_config: &Value,
    conn_def: Option<&PluginConnectorDef>,
    manifest: Option<&PluginManifest>,
    secrets: &Value,
) -> ApiResult<Option<HttpMcpClient>> {
    let resolve_candidate = |raw: &str| -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.contains("${") {
            let vars =
                build_template_vars_with_defaults(None, conn_config, conn_def, manifest, secrets);
            let substituted = substitute_template(trimmed, &vars);
            if substituted.contains("${") || substituted.trim().is_empty() {
                return None;
            }
            Some(substituted)
        } else {
            Some(trimmed.to_owned())
        }
    };

    let endpoint_opt = conn_config
        .get("url")
        .or_else(|| conn_config.get("values").and_then(|v| v.get("MCP_URL")))
        .or_else(|| conn_config.get("values").and_then(|v| v.get("mcpUrl")))
        .and_then(Value::as_str)
        .and_then(resolve_candidate)
        .or_else(|| {
            let def = conn_def?;
            if def.transport != ConnectorTransport::Http {
                return None;
            }
            let ep = def.endpoint.as_deref()?;
            resolve_candidate(ep)
        });
    let Some(endpoint) = endpoint_opt else {
        return Ok(None);
    };

    let mut headers = BTreeMap::new();
    if let Some(hdrs) = secrets.get("headers").and_then(Value::as_object) {
        for (k, v) in hdrs {
            if let Some(s) = v.as_str() {
                headers.insert(k.clone(), s.to_owned());
            }
        }
    }
    if !headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("authorization"))
        && let Some(tok) = secrets
            .get("accessToken")
            .or_else(|| secrets.get("token"))
            .or_else(|| secrets.get("API_TOKEN"))
            .or_else(|| secrets.get("GITHUB_TOKEN"))
            .or_else(|| secrets.get("access_token"))
            .or_else(|| secrets.get("oauth").and_then(|o| o.get("access_token")))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        headers.insert("Authorization".to_owned(), format!("Bearer {tok}"));
    }

    let client = HttpMcpClient::new(endpoint, headers, DEFAULT_HTTP_MCP_TIMEOUT)
        .map_err(|e| ApiError::from(e.to_core_error()))?;
    Ok(Some(client))
}

#[allow(clippy::too_many_arguments)]
async fn finalize_mcp_invocation(
    repo: &Spec011PluginRepo,
    call_id: &str,
    plugin_key: &str,
    transport_name: &str,
    connection_id: Option<Uuid>,
    bot_id: Option<Uuid>,
    run_id: Option<Uuid>,
    tool_name: &str,
    secrets_json: &Value,
    outcome: Result<McpCallResult, CoreError>,
) -> ApiResult<Json<Value>> {
    match outcome {
        Ok(res) if !res.is_error => {
            repo.record_invocation(
                call_id,
                connection_id,
                bot_id,
                run_id,
                tool_name,
                "completed",
                None,
            )
            .await?;
            let structured = parse_mcp_call_json_content(&res);
            Ok(Json(json!({
                "callId": call_id,
                "pluginKey": plugin_key,
                "transport": transport_name,
                "result": {
                    "content": res.content,
                    "isError": false,
                    "structured": structured,
                },
            })))
        }
        Ok(res) => {
            let raw_err = res
                .content
                .as_array()
                .and_then(|arr| arr.first())
                .and_then(|item| item.get("text"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| res.content.to_string());
            let safe_msg = redact_enterprise_error(&raw_err, secrets_json);
            repo.record_invocation(
                call_id,
                connection_id,
                bot_id,
                run_id,
                tool_name,
                "failed",
                Some(&safe_msg),
            )
            .await?;
            Err(ApiError::unavailable("plugin_tool_error", safe_msg))
        }
        Err(err) => {
            let safe_msg = redact_enterprise_error(err.message(), secrets_json);
            repo.record_invocation(
                call_id,
                connection_id,
                bot_id,
                run_id,
                tool_name,
                "failed",
                Some(&safe_msg),
            )
            .await?;
            Err(redacted_api_error(&err, safe_msg))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enterprise_secret_encode_and_dual_format_decode_roundtrip() {
        let secret_key = b"test-auth-secret-32-bytes-long!!";

        // 1. Structured secrets + accessToken
        let enc = encode_enterprise_connection_secrets(
            secret_key,
            Some(&json!({ "SIYUAN_API_TOKEN": "sy-tok-999", "env": { "EXTRA": "val" } })),
            Some("erp-tok-123"),
        )
        .unwrap()
        .unwrap();
        let conn = PluginConnection {
            id: new_uuid_v7(),
            plugin_key: "siyuan".to_owned(),
            account_label: "default".to_owned(),
            status: botseat_core::enums::PluginConnectionStatus::Ready,
            config: json!({}),
            secrets_enc: Some(enc),
            device_link_state: None,
            poll_lease_owner: None,
            poll_lease_expires_at: None,
            last_error: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let (sec_json, bearer) = decrypt_enterprise_connection_secrets(secret_key, Some(&conn));
        assert_eq!(sec_json["SIYUAN_API_TOKEN"], "sy-tok-999");
        assert_eq!(bearer.as_deref(), Some("erp-tok-123"));

        // 2. Legacy raw UTF-8 bearer token format remains 100% compatible
        let legacy_enc = encrypt_secret(secret_key, b"legacy-raw-token").unwrap();
        let legacy_conn = PluginConnection {
            secrets_enc: Some(legacy_enc),
            ..conn
        };
        let (legacy_json, legacy_bearer) =
            decrypt_enterprise_connection_secrets(secret_key, Some(&legacy_conn));
        assert_eq!(legacy_bearer.as_deref(), Some("legacy-raw-token"));
        assert_eq!(legacy_json["token"], "legacy-raw-token");

        // 3. Redaction strips decrypted secret values from error text
        let redacted =
            redact_enterprise_error("Upstream rejected sy-tok-999 and erp-tok-123", &sec_json);
        assert!(!redacted.contains("sy-tok-999"));
        assert!(!redacted.contains("erp-tok-123"));
    }

    #[test]
    fn resolves_builtin_connector_keys_and_aliases() {
        assert_eq!(resolve_builtin_connector_key("feishu"), Some("feishu-bot"));
        assert_eq!(
            resolve_builtin_connector_key("feishu-bot"),
            Some("feishu-bot")
        );
        assert_eq!(
            resolve_builtin_connector_key("dingtalk"),
            Some("dingtalk-bot")
        );
        assert_eq!(resolve_builtin_connector_key("siyuan"), Some("siyuan"));
        assert_eq!(
            resolve_builtin_connector_key("dingtalk-notify"),
            Some("dingtalk-notify")
        );
        assert_eq!(resolve_builtin_connector_key("corp-private-zip"), None);
    }

    #[test]
    fn extracts_lightweight_stdio_connector_and_ignores_skill_only_manifest() {
        let skill_only = json!({
            "pluginKey": "corp-private-zip",
            "version": "1.5.0",
            "name": "Corp Private Zip"
        });
        assert!(extract_connector_def_from_raw_manifest(&skill_only).is_none());

        let stdio_manifest = json!({
            "pluginKey": "corp-stdio",
            "version": "1.0.0",
            "connections": [{
                "id": "main",
                "transport": "stdio",
                "command": "python3",
                "args": ["${PLUGIN_ROOT}/server.py"],
                "persistentState": true
            }]
        });
        let def = extract_connector_def_from_raw_manifest(&stdio_manifest).unwrap();
        assert_eq!(def.transport, ConnectorTransport::Stdio);
        assert_eq!(def.command.as_deref(), Some("python3"));
        assert!(def.persistent_state);
    }
}
