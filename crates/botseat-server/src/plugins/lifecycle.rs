//! Plugin catalog, installation/update/rollback/uninstall, sources, independent drafts,
//! sanitized ZIP export, skills sync, and custom MCP-JSON preview/import (`FP-071`).

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use botseat_core::PluginPolicyAction;
use botseat_core::enterprise::{EnterprisePluginPolicyStatus, normalize_enterprise_plugin_key};
use botseat_core::enums::{PluginConnectionStatus, PluginInstallationStatus, SpaceType};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{
    NewEvent, PluginConnection, PluginDraft, PluginInstallation, PluginSource,
};
use botseat_db::{EventLogRepo, Spec010PluginRepo, encrypt_secret};
use botseat_plugins::connectors::{
    FEATURED_PLUGIN_KEYS, PLUGIN_CATEGORIES, builtin_plugin_catalog, builtin_plugin_package_files,
    builtin_plugin_usage_tips, builtin_tool_display_text, find_builtin_manifest,
    native_connection_tools, plugin_category,
};
use botseat_plugins::custom_mcp::{
    CustomMcpTransport, ensure_stdio_confirmed, parse_custom_mcp_json,
};
use botseat_plugins::host_gate::{DiscoveredMcpTool, filter_bot_visible_tools};
use botseat_plugins::lazy_catalog::ToolPinMode;
use botseat_plugins::manifest::{
    ComponentKind, ConnectorAuth, ConnectorTransport, MAX_PACKAGE_BYTES, PluginConnectorDef,
    PluginLocalizedText, PluginManifest, ToolRisk, export_sanitized_zip, sha256_hex_bytes,
    validate_manifest,
};
use botseat_plugins::mcp_client::{
    DEFAULT_HTTP_MCP_TIMEOUT, HttpMcpClient, McpTransport, StdioMcpClient,
};
use botseat_plugins::package_cache::PluginPackageCache;
use botseat_plugins::package_import::{
    extract_extra_files_from_zip, import_plugin_files, import_plugin_zip,
    package_changes_with_files, resolve_skill_content_from_files,
};
use botseat_plugins::permission_gate::ToolPermissionMode;
use botseat_plugins::synthesize_enterprise_plugin_manifest;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::plugins::{connection_visible_to, load_owner_tool_catalog_state};
use crate::state::AppState;

/// `GET /api/plugins/schema`
/// Returns the canonical JSON Schema for `PluginManifest` (`Spec 010.6`).
pub async fn get_plugin_manifest_schema(
    Extension(_auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    Ok(Json(
        botseat_plugins::manifest::plugin_manifest_json_schema(),
    ))
}

/// `GET /api/plugins`
///
/// Returns marketplace cards for every built-in plugin plus any installed third-party
/// package, enriched with category, auth kind, capability counts and the aggregate
/// connection status of the caller's visible connections.
pub async fn list_plugins(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let installed = repo.list_installations().await?;
    let connections: Vec<PluginConnection> = repo
        .list_connections(None)
        .await?
        .into_iter()
        .filter(|c| connection_visible_to(c, &auth))
        .collect();
    let installed_keys: BTreeSet<&str> = installed.iter().map(|i| i.plugin_key.as_str()).collect();
    let builtin = builtin_plugin_catalog();
    let builtin_keys: BTreeSet<String> = builtin.iter().map(|m| m.key.clone()).collect();
    let hub_cfg = state.config.plugin_hub_config();
    let is_enterprise = auth.space_type == SpaceType::Enterprise || hub_cfg.is_enterprise;
    let ent_policy = if is_enterprise {
        let mut eff_cfg = hub_cfg.clone();
        eff_cfg.is_enterprise = true;
        if let Some(ref eid) = auth.enterprise_id {
            eff_cfg.enterprise_id = Some(eid.clone());
        }
        Some(
            state
                .enterprise
                .plugin_policy
                .get_effective_policy(&eff_cfg, &auth.user_id, false)
                .await,
        )
    } else {
        None
    };
    // Spec 014 (R1 #1): `enterpriseLocked` denotes read-only disabled state, NOT normal Hub-authorized
    // MCP plugins! Authorized `enterprise_mcp` / `online_mcp` items MUST remain installable & configurable.
    let is_locked = |key: &str| -> bool {
        let Some(ref policy) = ent_policy else {
            return false;
        };
        policy
            .allowed_plugins
            .get(key)
            .is_some_and(|item| !item.enabled)
    };
    let dingtalk_connected = installed_keys.contains("dingtalk-workspace")
        && state
            .dingtalk_runtime
            .cached_status()
            .is_some_and(|st| st.connection == "connected");

    let mut catalog: Vec<Value> = Vec::new();
    let mut emitted_keys: BTreeSet<String> = BTreeSet::new();

    if let Some(ref policy) = ent_policy {
        let synced = policy.policy_status == EnterprisePluginPolicyStatus::Synced;
        // 1. Authorized built-in plugins (strict allowlist; empty on Fail-Closed unavailable)
        if synced {
            for m in &builtin {
                let norm_key = normalize_enterprise_plugin_key(&m.key);
                if policy.check_plugin_allowed(&norm_key).is_ok() {
                    let mut card = plugin_card(
                        m,
                        installed_keys.contains(m.key.as_str()),
                        &connections,
                        is_locked(&m.key),
                        dingtalk_connected,
                        false,
                    );
                    if let Some(obj) = card.as_object_mut() {
                        obj.insert("sourceOrigin".to_owned(), json!("builtin"));
                        obj.insert("enterpriseManaged".to_owned(), json!(true));
                        obj.insert("revokedByPolicy".to_owned(), json!(false));
                        obj.insert("canUninstall".to_owned(), json!(true));
                    }
                    emitted_keys.insert(norm_key);
                    catalog.push(card);
                }
            }

            // 2. Hub-authorized managed MCP / online curated / private package items
            for (norm_key, item) in &policy.allowed_plugins {
                if !item.enabled || emitted_keys.contains(norm_key) {
                    continue;
                }
                if item.source_origin == "builtin" {
                    continue;
                }
                // Spec 014 (R1 #6): For managed MCPs, always prefer freshly synthesized manifest from
                // the latest Hub policy so updated endpoints/setupFields/metadata take effect immediately
                // (and legacy `{"mcp": ...}` records are seamlessly upgraded).
                let manifest =
                    if matches!(item.source_origin.as_str(), "enterprise_mcp" | "online_mcp") {
                        synthesize_enterprise_plugin_manifest(item)
                            .ok()
                            .or_else(|| {
                                installed
                                    .iter()
                                    .find(|i| {
                                        normalize_enterprise_plugin_key(&i.plugin_key) == *norm_key
                                    })
                                    .and_then(|inst| {
                                        serde_json::from_value::<PluginManifest>(
                                            inst.manifest.clone(),
                                        )
                                        .ok()
                                    })
                            })
                    } else {
                        installed
                            .iter()
                            .find(|i| normalize_enterprise_plugin_key(&i.plugin_key) == *norm_key)
                            .and_then(|inst| {
                                serde_json::from_value::<PluginManifest>(inst.manifest.clone()).ok()
                            })
                            .or_else(|| synthesize_enterprise_plugin_manifest(item).ok())
                    };
                let Some(manifest) = manifest else {
                    continue;
                };
                let is_installed = installed_keys.contains(manifest.key.as_str());
                let mut card = plugin_card(
                    &manifest,
                    is_installed,
                    &connections,
                    is_locked(&manifest.key),
                    dingtalk_connected,
                    true,
                );
                if let Some(obj) = card.as_object_mut() {
                    obj.insert("sourceOrigin".to_owned(), json!(item.source_origin));
                    obj.insert("enterpriseManaged".to_owned(), json!(true));
                    obj.insert("revokedByPolicy".to_owned(), json!(false));
                    obj.insert("canUninstall".to_owned(), json!(true));
                    if let Some(ref mcp) = item.mcp_config {
                        obj.insert("credentialMode".to_owned(), json!(mcp.credential_mode));
                        obj.insert("hasSharedSecrets".to_owned(), json!(mcp.has_shared_secrets));
                    }
                    if let Some(ref os) = item.online_source {
                        obj.insert("onlineSource".to_owned(), json!(os));
                    }
                    if matches!(item.source_origin.as_str(), "enterprise_mcp" | "online_mcp") {
                        obj.insert("source".to_owned(), json!("mcp"));
                    }
                }
                emitted_keys.insert(norm_key.clone());
                catalog.push(card);
            }
        }

        // 3. Previously installed plugins that are now revoked / unauthorized / unavailable:
        //    keep visible ONLY in "Installed" tab with `revokedByPolicy = true, canUninstall = true`.
        for inst in &installed {
            let norm_key = normalize_enterprise_plugin_key(&inst.plugin_key);
            if emitted_keys.contains(&norm_key) {
                continue;
            }
            let manifest = find_builtin_manifest(&inst.plugin_key)
                .or_else(|| serde_json::from_value::<PluginManifest>(inst.manifest.clone()).ok())
                .unwrap_or_else(|| fallback_revoked_manifest(inst));
            let is_builtin = builtin_keys.contains(&manifest.key);
            // Spec 014 (R1 #1): Keep `enterpriseLocked = false` on revoked plugins and drive UI
            // via `revokedByPolicy = true, canUninstall = true` so disconnect/delete/uninstall stay accessible.
            let mut card = plugin_card(
                &manifest,
                true,
                &connections,
                false,
                dingtalk_connected,
                !is_builtin,
            );
            if let Some(obj) = card.as_object_mut() {
                obj.insert("enterpriseManaged".to_owned(), json!(true));
                obj.insert("revokedByPolicy".to_owned(), json!(true));
                obj.insert("canUninstall".to_owned(), json!(true));
                if let Some(orig) = inst.manifest.get("sourceOrigin").and_then(Value::as_str) {
                    obj.insert("sourceOrigin".to_owned(), json!(orig));
                }
            }
            emitted_keys.insert(norm_key);
            catalog.push(card);
        }
    } else {
        // Personal mode: zero Hub calls, unrestricted full local catalog
        catalog = builtin
            .iter()
            .map(|m| {
                plugin_card(
                    m,
                    installed_keys.contains(m.key.as_str()),
                    &connections,
                    false,
                    dingtalk_connected,
                    false,
                )
            })
            .collect();
        for inst in installed
            .iter()
            .filter(|i| !builtin_keys.contains(&i.plugin_key))
        {
            if let Ok(manifest) = serde_json::from_value::<PluginManifest>(inst.manifest.clone()) {
                catalog.push(plugin_card(
                    &manifest,
                    true,
                    &connections,
                    false,
                    dingtalk_connected,
                    true,
                ));
            }
        }
    }
    let (lazy_cfg, perm_gate) = load_owner_tool_catalog_state(&state.pool, &auth.user_id).await?;
    // Localized plugin display names for the settings "Tools & Permissions" page (Spec 005.4).
    let mut plugin_names: BTreeMap<String, PluginLocalizedText> = builtin
        .iter()
        .map(|m| (m.key.clone(), m.name.clone()))
        .collect();
    for inst in &installed {
        if let Ok(manifest) = serde_json::from_value::<PluginManifest>(inst.manifest.clone()) {
            plugin_names.entry(manifest.key).or_insert(manifest.name);
        }
    }
    let mut seen_tools = BTreeSet::new();
    let mut tools_list: Vec<Value> = Vec::new();
    for conn in connections
        .iter()
        .filter(|c| c.status == PluginConnectionStatus::Ready)
    {
        if let Some(ref policy) = ent_policy {
            let norm = normalize_enterprise_plugin_key(&conn.plugin_key);
            if policy.check_plugin_allowed(&norm).is_err() {
                continue;
            }
        }
        let discovered = resolve_visible_connection_tools(conn);
        let source_label = plugin_source_label(&conn.plugin_key);
        for tool in discovered {
            let tool_id = format!("{}:{}", conn.plugin_key, tool.name);
            if !seen_tools.insert(tool_id.clone()) {
                continue;
            }
            let read_only = tool.is_read_only();
            let pin_mode = lazy_cfg
                .pin_overrides
                .get(&tool_id)
                .copied()
                .unwrap_or(ToolPinMode::Auto);
            let catalog_mode = match pin_mode {
                ToolPinMode::Auto => "auto",
                ToolPinMode::Pin => "pin",
                ToolPinMode::Lazy => "lazy",
            };
            let approval_mode = perm_gate.mode_of(&tool_id, &tool.name);
            let approval = match approval_mode {
                ToolPermissionMode::Allow => "allow",
                ToolPermissionMode::Ask => "ask",
                ToolPermissionMode::Block => "block",
                ToolPermissionMode::Default => {
                    if read_only || conn.plugin_key == "whatsapp" {
                        "allow"
                    } else {
                        "ask"
                    }
                }
            };
            // Display-only text (Spec 005.4); never fed back into model-facing tool contracts.
            let display = builtin_tool_display_text(&conn.plugin_key, &tool.name);
            let risk = match tool.risk {
                Some(ToolRisk::Destructive) => "destructive",
                _ if read_only => "read",
                _ => "write",
            };
            tools_list.push(json!({
                "name": tool_id,
                "source": source_label,
                "access": if read_only { "read" } else { "write" },
                "catalogMode": catalog_mode,
                "approval": approval,
                // Smart mode (Spec 005.4) treats a tool as customized only when the owner
                // stored a non-default choice.
                "approvalCustomized": approval_mode != ToolPermissionMode::Default,
                "catalogModeCustomized": pin_mode != ToolPinMode::Auto,
                "pluginKey": conn.plugin_key,
                "toolName": tool.name,
                "pluginName": plugin_names.get(&conn.plugin_key),
                "title": display.as_ref().map(|d| &d.title),
                "summary": display.as_ref().and_then(|d| d.description.as_ref()),
                "description": tool.description,
                "risk": risk,
            }));
        }
    }

    let mut resp = json!({
        "plugins": catalog,
        "categories": PLUGIN_CATEGORIES,
        "installed": installed,
        "lazyThreshold": lazy_cfg.threshold,
        "tools": tools_list,
    });
    if let Some(ref policy) = ent_policy
        && let Some(obj) = resp.as_object_mut()
    {
        let status_str = if policy.policy_status == EnterprisePluginPolicyStatus::Synced {
            "synced"
        } else {
            "unavailable"
        };
        obj.insert("managed".to_owned(), json!(true));
        obj.insert("policyStatus".to_owned(), json!(status_str));
        obj.insert("policyVersion".to_owned(), json!(policy.policy_version));
        obj.insert(
            "allowCustomMcp".to_owned(),
            json!(
                policy.policy_status == EnterprisePluginPolicyStatus::Synced
                    && policy.allow_custom_mcp
            ),
        );
        obj.insert(
            "allowCustomPluginSources".to_owned(),
            json!(
                policy.policy_status == EnterprisePluginPolicyStatus::Synced
                    && policy.allow_custom_plugin_sources
            ),
        );
    }

    Ok(Json(resp))
}

fn fallback_revoked_manifest(inst: &PluginInstallation) -> PluginManifest {
    let name_en = inst
        .manifest
        .get("name")
        .and_then(|v| v.as_str().or_else(|| v.get("en").and_then(Value::as_str)))
        .unwrap_or(&inst.plugin_key)
        .to_owned();
    let name_zh = inst
        .manifest
        .get("displayNameZh")
        .and_then(Value::as_str)
        .or_else(|| {
            inst.manifest
                .get("name")
                .and_then(|v| v.get("zhCn").or_else(|| v.get("zh-CN")))
                .and_then(Value::as_str)
        })
        .map(str::to_owned);
    PluginManifest {
        schema_version: 1,
        key: inst.plugin_key.clone(),
        version: inst.version.clone(),
        name: PluginLocalizedText {
            en: name_en,
            zh_cn: name_zh,
        },
        description: PluginLocalizedText {
            en: String::new(),
            zh_cn: None,
        },
        components: vec![ComponentKind::Mcp],
        icon_data_url: None,
        personal_mode_only: false,
        author: Some("Enterprise Hub".to_owned()),
        connections: Vec::new(),
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    }
}

fn plugin_source_for_key(key: &str) -> &'static str {
    if key.starts_with("openapi.") {
        "openapi"
    } else if key.starts_with("pipedream.") {
        "pipedream"
    } else if key == "composio" || key.starts_with("composio.") {
        "composio"
    } else if key.starts_with("custom-mcp.") {
        "mcp"
    } else {
        "marketplace"
    }
}

fn plugin_source_label(key: &str) -> &'static str {
    match plugin_source_for_key(key) {
        "openapi" => "OpenAPI",
        "pipedream" => "Pipedream",
        "composio" => "Composio",
        "mcp" => "MCP",
        _ => "Plugin",
    }
}

/// Marketplace card JSON for one manifest (legacy fields kept for older clients).
fn plugin_card(
    m: &PluginManifest,
    installed: bool,
    connections: &[PluginConnection],
    enterprise_locked: bool,
    dingtalk_connected: bool,
    third_party: bool,
) -> Value {
    let auth_kind = if m.connections.iter().any(|c| c.device_link.is_some()) {
        "qr"
    } else if m.connections.iter().any(|c| c.auth == ConnectorAuth::Oauth) {
        "oauth"
    } else if m.connections.iter().any(|c| c.auth == ConnectorAuth::Token)
        || m.setup_fields.iter().any(|f| f.secret)
        || m.connections
            .iter()
            .filter_map(|c| c.setup.as_ref())
            .any(|s| s.fields.iter().any(|f| f.secret))
    {
        "api_key"
    } else {
        "none"
    };
    let own: Vec<&PluginConnection> = connections
        .iter()
        .filter(|c| c.plugin_key == m.key)
        .collect();
    // Custom MCP packages declare no tools in the manifest; their bot-visible tools
    // live in each connection's discovered `tool_snapshot`.
    let manifest_tools = m
        .connections
        .iter()
        .flat_map(|c| c.tools.iter())
        .filter(|t| !t.host_only)
        .count();
    let tool_count = if manifest_tools > 0 {
        manifest_tools
    } else {
        own.iter()
            .filter_map(|c| c.config.get("tool_snapshot").and_then(Value::as_array))
            .map(Vec::len)
            .max()
            .unwrap_or(0)
    };
    let statuses: Vec<PluginConnectionStatus> = own.iter().map(|c| c.status).collect();
    let mut connection_status = [
        PluginConnectionStatus::Ready,
        PluginConnectionStatus::NeedsAuth,
        PluginConnectionStatus::Error,
        PluginConnectionStatus::Revoked,
        PluginConnectionStatus::Disconnected,
    ]
    .into_iter()
    .find(|s| statuses.contains(s));
    if installed
        && m.key == "dingtalk-workspace"
        && connection_status.is_none()
        && dingtalk_connected
    {
        connection_status = Some(PluginConnectionStatus::Ready);
    }
    let storage_def = m.connections.iter().find_map(|c| c.storage.as_ref());
    let usage_tips = builtin_plugin_usage_tips(&m.key);
    json!({
        "key": m.key,
        "version": m.version,
        "name": m.name,
        "source": plugin_source_for_key(&m.key),
        "description": m.description,
        "personalModeOnly": m.personal_mode_only,
        "author": m.author,
        "thirdParty": third_party,
        "enterpriseLocked": enterprise_locked,
        "installed": installed,
        "logoUrl": m.icon_data_url,
        "category": plugin_category(&m.key),
        "featured": FEATURED_PLUGIN_KEYS.contains(&m.key.as_str()),
        "authKind": auth_kind,
        "components": m.components,
        "toolCount": tool_count,
        "skillCount": m.skills.len(),
        "connectionCount": statuses.len(),
        "connectionStatus": connection_status,
        "connected": connection_status == Some(PluginConnectionStatus::Ready),
        "hasStorage": storage_def.is_some(),
        "storageCapabilities": storage_def.map(|s| s.effective_capabilities()),
        "usageTips": usage_tips,
    })
}

/// `GET /api/plugin-management`
pub async fn get_plugin_management(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let mut installations = repo.list_installations().await?;
    let hub_cfg = state.config.plugin_hub_config();
    let is_enterprise = auth.space_type == SpaceType::Enterprise || hub_cfg.is_enterprise;
    let ent_policy = if is_enterprise {
        let mut eff_cfg = hub_cfg.clone();
        eff_cfg.is_enterprise = true;
        if let Some(ref eid) = auth.enterprise_id {
            eff_cfg.enterprise_id = Some(eid.clone());
        }
        Some(
            state
                .enterprise
                .plugin_policy
                .get_effective_policy(&eff_cfg, &auth.user_id, false)
                .await,
        )
    } else {
        None
    };
    // Stored manifests predate plugin-directory locale files or Hub MCP config updates;
    // always serve the freshest built-in or freshly synthesized enterprise MCP manifest.
    for inst in &mut installations {
        if let Some(current) = find_builtin_manifest(&inst.plugin_key)
            && let Ok(value) = serde_json::to_value(&current)
        {
            inst.manifest = value;
            continue;
        }
        if let Some(ref policy) = ent_policy {
            let norm = normalize_enterprise_plugin_key(&inst.plugin_key);
            if let Some(item) = policy.allowed_plugins.get(&norm)
                && matches!(item.source_origin.as_str(), "enterprise_mcp" | "online_mcp")
                && let Ok(synth) = synthesize_enterprise_plugin_manifest(item)
                && let Ok(value) = serde_json::to_value(&synth)
            {
                inst.manifest = value;
            }
        }
    }
    let drafts = repo.list_drafts().await?;
    let sources = repo.list_sources().await?;
    let connections: Vec<PluginConnection> = repo
        .list_connections(None)
        .await?
        .into_iter()
        .filter(|c| connection_visible_to(c, &auth))
        .collect();
    Ok(Json(json!({
        "installations": installations,
        "drafts": drafts,
        "sources": sources,
        "connections": connections,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerQuery {
    pub bot_id: Option<Uuid>,
}

/// `GET /api/plugins/composer?botId=<uuid>`
pub async fn get_plugins_composer(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<ComposerQuery>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let connections: Vec<PluginConnection> = repo
        .list_connections(None)
        .await?
        .into_iter()
        .filter(|c| c.status == PluginConnectionStatus::Ready && connection_visible_to(c, &auth))
        .collect();
    let ready: Vec<Value> = connections
        .iter()
        .map(|c| {
            let tools = serde_json::to_value(resolve_visible_connection_tools(c))
                .unwrap_or_else(|_| json!([]));
            json!({
                "connectionId": c.id,
                "pluginKey": c.plugin_key,
                "accountLabel": c.account_label,
                "tools": tools,
            })
        })
        .collect();

    let mut storage_connections: Vec<Value> = Vec::new();
    for c in &connections {
        if state
            .plugins
            .check_policy(&auth, Some(&c.plugin_key), PluginPolicyAction::InvokeTool)
            .is_err()
        {
            continue;
        }
        if let Some(st_def) =
            crate::plugins::storage_service::resolve_effective_storage_def(&repo, &c.plugin_key)
                .await
        {
            let manifest = repo
                .get_installation(&c.plugin_key)
                .await
                .ok()
                .flatten()
                .and_then(|inst| serde_json::from_value::<PluginManifest>(inst.manifest).ok())
                .or_else(|| find_builtin_manifest(&c.plugin_key));
            let plugin_name = manifest
                .as_ref()
                .map(|m| json!(m.name))
                .unwrap_or_else(|| json!({ "en": c.plugin_key, "zhCn": c.plugin_key }));
            let icon_url = manifest.as_ref().and_then(|m| m.icon_data_url.clone());
            storage_connections.push(json!({
                "connectionId": c.id,
                "pluginKey": c.plugin_key,
                "pluginName": plugin_name,
                "accountLabel": c.account_label,
                "providerKind": st_def.provider_kind,
                "iconUrl": icon_url,
                "capabilities": st_def.effective_capabilities(),
            }));
        }
    }

    Ok(Json(json!({
        "botId": query.bot_id,
        "connections": ready,
        "storageConnections": storage_connections,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallPluginRequest {
    pub plugin_key: Option<String>,
    pub manifest: Option<PluginManifest>,
    pub source_id: Option<Uuid>,
}

/// `POST /api/plugins/install`
pub async fn install_plugin(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<InstallPluginRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    install_plugin_with_archive(state, auth, req, None).await
}

pub(crate) async fn install_plugin_with_archive(
    state: AppState,
    auth: AuthContext,
    req: InstallPluginRequest,
    incoming_archive: Option<Vec<u8>>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let hub_cfg = state.config.plugin_hub_config();
    let is_enterprise = auth.space_type == SpaceType::Enterprise || hub_cfg.is_enterprise;

    // Enterprise mode (Spec 014 M5): ignore client-supplied manifests for Hub-governed installs,
    // always execute uncached real-time `install-check`, and dispatch builtin / hosted package /
    // managed MCP through one unified Spec 010 installation path.
    let mut enterprise_shared_headers: Option<BTreeMap<String, String>> = None;
    let mut enterprise_auto_connect_mcp = false;
    let mut enterprise_needs_personal_auth = false;
    let mut enterprise_source_origin: Option<String> = None;
    let mut enterprise_downloaded_archive: Option<Vec<u8>> = None;

    let manifest = if is_enterprise {
        let raw_key = req
            .plugin_key
            .as_deref()
            .or_else(|| req.manifest.as_ref().map(|m| m.key.as_str()))
            .map(normalize_enterprise_plugin_key)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiError::bad_request(
                    "invalid_manifest",
                    "pluginKey is required in enterprise mode",
                )
            })?;

        let mut eff_cfg = hub_cfg.clone();
        eff_cfg.is_enterprise = true;
        if let Some(ref eid) = auth.enterprise_id {
            eff_cfg.enterprise_id = Some(eid.clone());
        }

        let allowed_item = state
            .enterprise
            .plugin_policy
            .install_check(&eff_cfg, &auth.user_id, &raw_key)
            .await?;

        let effective_item = match allowed_item {
            Some(item) => Some(item),
            None => {
                let pol = state
                    .enterprise
                    .plugin_policy
                    .get_effective_policy(&eff_cfg, &auth.user_id, false)
                    .await;
                pol.allowed_plugins.get(&raw_key).cloned()
            }
        };

        if let Some(item) = effective_item {
            enterprise_source_origin = Some(item.source_origin.clone());
            match item.source_origin.as_str() {
                "enterprise_custom" | "online_package" => {
                    let dl_path = item.package_download_path.as_deref().ok_or_else(|| {
                        ApiError::bad_request(
                            "plugin_package_invalid",
                            "Hosted enterprise/online plugin missing packageDownloadPath",
                        )
                    })?;
                    let expected_sha = item.package_sha256.as_deref().ok_or_else(|| {
                        ApiError::bad_request(
                            "plugin_package_invalid",
                            "Hosted enterprise/online plugin missing packageSha256",
                        )
                    })?;
                    let cache_root = state.config.asset_root.join("enterprise-plugins");
                    let pkg = state
                        .enterprise
                        .plugin_policy
                        .download_private_package(
                            &eff_cfg,
                            &auth.user_id,
                            &raw_key,
                            dl_path,
                            expected_sha,
                            &cache_root,
                        )
                        .await?;
                    enterprise_downloaded_archive = Some(pkg.archive_bytes.clone());
                    let mut parsed_manifest =
                        serde_json::from_value::<PluginManifest>(pkg.manifest).or_else(|_| {
                            import_plugin_zip(
                                &pkg.archive_bytes,
                                &std::collections::BTreeSet::new(),
                            )
                            .map(|imp| imp.manifest)
                            .map_err(|e| ApiError::bad_request("invalid_manifest", e.to_string()))
                        })?;
                    // Spec 014 (R1 #4): Always align manifest key to the Hub-authorized `pluginKey`
                    // so custom keys on Hub never get misclassified as `revokedByPolicy`.
                    parsed_manifest.key = raw_key.clone();
                    parsed_manifest
                }
                "enterprise_mcp" | "online_mcp" => {
                    let synth = synthesize_enterprise_plugin_manifest(&item)?;
                    if let Some(ref mcp) = item.mcp_config {
                        let is_shared = mcp.credential_mode == "enterprise_shared";
                        if is_shared && !mcp.shared_headers.is_empty() {
                            enterprise_shared_headers = Some(mcp.shared_headers.clone());
                        }
                        if is_shared
                            || mcp.auth.eq_ignore_ascii_case("none") && mcp.setup_fields.is_empty()
                        {
                            enterprise_auto_connect_mcp = true;
                        } else {
                            enterprise_needs_personal_auth = true;
                        }
                    }
                    synth
                }
                _ => find_builtin_manifest(&raw_key).ok_or_else(|| {
                    ApiError::not_found(
                        "plugin_not_found",
                        format!("Built-in plugin '{raw_key}' not found"),
                    )
                })?,
            }
        } else {
            find_builtin_manifest(&raw_key).ok_or_else(|| {
                ApiError::not_found("plugin_not_found", format!("Plugin '{raw_key}' not found"))
            })?
        }
    } else {
        let m = match (req.manifest, req.plugin_key) {
            (Some(m), _) => m,
            (None, Some(key)) => {
                match find_builtin_manifest(&key) {
                    Some(m) => m,
                    None => {
                        let existing_inst = repo.get_installation(&key).await?.ok_or_else(|| {
                        ApiError::not_found(
                            "plugin_not_found",
                            format!("Plugin '{key}' not found in built-in catalog or installations"),
                        )
                    })?;
                        serde_json::from_value::<PluginManifest>(existing_inst.manifest).map_err(
                            |e| {
                                ApiError::bad_request(
                                    "invalid_manifest",
                                    format!("Stored manifest for '{key}' is invalid: {e}"),
                                )
                            },
                        )?
                    }
                }
            }
            (None, None) => {
                return Err(ApiError::bad_request(
                    "invalid_manifest",
                    "Either pluginKey or manifest must be supplied",
                ));
            }
        };
        state
            .plugins
            .check_policy(&auth, Some(&m.key), PluginPolicyAction::InstallPlugin)?;
        m
    };

    let incoming_archive = enterprise_downloaded_archive.or(incoming_archive);

    let existing_envs = collect_existing_global_envs(&repo, Some(&manifest.key)).await?;
    validate_manifest(&manifest, &existing_envs)?;

    // Preserve previous archive extra files on manifest-only upgrade if no new archive was provided
    let effective_archive_raw = match incoming_archive {
        Some(bytes) => Some(bytes),
        None => repo.get_installation_package_archive(&manifest.key).await?,
    };
    let extra_files = match effective_archive_raw.as_deref() {
        Some(bytes) => extract_extra_files_from_zip(bytes)?,
        None => BTreeMap::new(),
    };

    // Hydrate `skill.path` -> `SKILL.md` into manifest/saved_skills when inline content is empty
    let mut manifest = manifest;
    for skill in &mut manifest.skills {
        if skill.content.as_deref().is_none_or(|c| c.trim().is_empty())
            && let Some(resolved) = resolve_skill_content_from_files(skill, &extra_files)
        {
            skill.content = Some(resolved);
        }
    }

    let manifest_val = serde_json::to_value(&manifest)
        .map_err(|e| ApiError::bad_request("invalid_manifest", e.to_string()))?;
    let now = Utc::now();

    // Preserve previous manifest in config if upgrading for rollback support
    let prev = repo.get_installation(&manifest.key).await?;
    let mut stored_manifest = manifest_val.clone();
    if let Some(ref origin) = enterprise_source_origin
        && let Some(obj) = stored_manifest.as_object_mut()
    {
        obj.insert("sourceOrigin".to_owned(), json!(origin));
    }
    if let Some(p) = prev
        && let Some(obj) = stored_manifest.as_object_mut()
    {
        obj.insert("_previousVersion".to_owned(), json!(p.version));
        obj.insert("_previousManifest".to_owned(), p.manifest);
    }

    // Spec 010.5 (`FP-101`): Download & double-SHA-256-verify the on-demand WhatsApp runtime
    if manifest.key == "whatsapp"
        && std::env::var("BOTSEAT_TEST_DB_EPHEMERAL").as_deref() != Ok("1")
        && botseat_plugins::connectors::whatsapp::current_platform_key().is_some()
    {
        let runtime_root = state
            .connector_supervisor
            .plugin_state_root()
            .join("_runtime");
        botseat_plugins::connectors::whatsapp::ensure_whatsapp_runtime(&runtime_root)
            .await
            .map_err(ApiError::from)?;
    }

    // Spec 010.6: Materialize sanitized ZIP package to content-addressed cache when package files exist
    let (final_archive, install_path, sha) =
        if effective_archive_raw.is_some() || !extra_files.is_empty() {
            let rebuilt_zip = export_sanitized_zip(&manifest, &extra_files)?;
            let cache =
                PluginPackageCache::from_state_root(state.connector_supervisor.plugin_state_root());
            let materialized = cache.materialize_zip(&rebuilt_zip)?;
            (
                Some(rebuilt_zip),
                materialized.root_dir.display().to_string(),
                materialized.sha256,
            )
        } else {
            (
                None,
                format!("plugins/{}", manifest.key),
                sha256_hex_bytes(manifest_val.to_string().as_bytes()),
            )
        };

    let inst = PluginInstallation {
        id: new_uuid_v7(),
        plugin_key: manifest.key.clone(),
        version: manifest.version.clone(),
        source_id: req.source_id,
        status: PluginInstallationStatus::Installed,
        manifest: stored_manifest,
        install_path,
        sha256: sha,
        created_at: now,
        updated_at: now,
    };
    repo.upsert_installation(&inst).await?;
    if let Some(ref archive_bytes) = final_archive {
        repo.set_installation_package_archive(&manifest.key, Some(archive_bytes))
            .await?;
    }

    // Sync skills into `14 saved_skills` (including `skill.path` hydrated from package archive)
    let skills: Vec<(String, String, Option<String>, String)> = manifest
        .skills
        .iter()
        .map(|s| {
            (
                s.slug.clone(),
                s.name.clone(),
                s.description.clone(),
                resolve_skill_content_from_files(s, &extra_files).unwrap_or_default(),
            )
        })
        .collect();
    let synced_skills = repo.sync_plugin_skills(&manifest.key, &skills).await?;

    // Ensure at least one default connection exists for MCP connectors (preserving existing credentials on upgrade)
    let existing_conns: Vec<PluginConnection> = repo
        .list_connections(Some(&manifest.key))
        .await?
        .into_iter()
        .filter(|c| connection_visible_to(c, &auth))
        .collect();
    if existing_conns.is_empty() && !manifest.connections.is_empty() {
        let conn_def = &manifest.connections[0];
        let discovered: Vec<DiscoveredMcpTool> = conn_def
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
        let mut visible = filter_bot_visible_tools(Some(conn_def), &discovered);
        let mut conn_config = json!({
            "ownerUserId": auth.user_id,
            "values": {},
            "tool_snapshot": visible,
            "runtime_generation": 1,
        });
        apply_manifest_transport_to_conn_config(&manifest.key, conn_def, &mut conn_config);

        let mut initial_status = if enterprise_needs_personal_auth {
            PluginConnectionStatus::NeedsAuth
        } else {
            PluginConnectionStatus::Disconnected
        };
        let mut last_error: Option<String> = None;

        let secrets_val = if let Some(ref shared_hdrs) = enterprise_shared_headers {
            json!({ "headers": shared_hdrs })
        } else {
            json!({})
        };
        let secrets_enc = if enterprise_shared_headers.is_some() {
            let raw_bytes = serde_json::to_vec(&secrets_val).unwrap_or_default();
            Some(encrypt_secret(&state.config.auth_secret, &raw_bytes)?)
        } else {
            None
        };

        // Spec 014 Req 4.6: For `enterprise_shared` or `auth = none` managed MCPs, auto-probe
        // `initialize` + `tools/list` on install and enter `ready` immediately.
        if enterprise_auto_connect_mcp && let Some(ref endpoint) = conn_def.endpoint {
            let headers = crate::plugins::connections::build_http_mcp_headers_with_def(
                Some(conn_def),
                &conn_config,
                &secrets_val,
            );
            let probe_res: Result<Vec<DiscoveredMcpTool>, botseat_core::CoreError> = async {
                let client = HttpMcpClient::new(endpoint, headers, DEFAULT_HTTP_MCP_TIMEOUT)
                    .map_err(|e| e.to_core_error())?;
                client.initialize().await.map_err(|e| e.to_core_error())?;
                client.list_tools().await.map_err(|e| e.to_core_error())
            }
            .await;
            match probe_res {
                Ok(probed) => {
                    visible = filter_bot_visible_tools(Some(conn_def), &probed);
                    conn_config["tool_snapshot"] =
                        serde_json::to_value(&visible).unwrap_or_else(|_| json!([]));
                    initial_status = PluginConnectionStatus::Ready;
                }
                Err(err) => {
                    initial_status = PluginConnectionStatus::Error;
                    last_error = Some(err.message().to_owned());
                }
            }
        }

        let conn = PluginConnection {
            id: new_uuid_v7(),
            plugin_key: manifest.key.clone(),
            account_label: manifest.name.en.clone(),
            status: initial_status,
            config: conn_config,
            secrets_enc,
            device_link_state: None,
            poll_lease_owner: None,
            poll_lease_expires_at: None,
            last_error,
            created_at: now,
            updated_at: now,
        };
        repo.insert_connection(&conn).await?;
    } else if find_builtin_manifest(&manifest.key).is_none()
        && let Some(conn_def) = manifest.connections.first()
    {
        // Spec 010.6 (P1-6) + Spec 014: Refresh manifest-derived transport fields (and shared
        // encrypted headers when rotated) on existing connections while preserving user `values`.
        let rotated_secrets_enc = if let Some(ref shared_hdrs) = enterprise_shared_headers {
            let raw_bytes =
                serde_json::to_vec(&json!({ "headers": shared_hdrs })).unwrap_or_default();
            Some(encrypt_secret(&state.config.auth_secret, &raw_bytes)?)
        } else {
            None
        };
        for conn in existing_conns {
            let mut next_cfg = conn.config.clone();
            apply_manifest_transport_to_conn_config(&manifest.key, conn_def, &mut next_cfg);
            let next_gen = next_cfg
                .get("runtime_generation")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                + 1;
            next_cfg["runtime_generation"] = json!(next_gen);
            let _ = repo
                .update_connection_state(
                    conn.id,
                    conn.status,
                    &next_cfg,
                    rotated_secrets_enc.as_deref(),
                    conn.last_error.as_deref(),
                )
                .await;
        }
    }

    let mut tx = state.pool.begin().await?;
    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::PLUGIN_INSTALLED.to_owned(),
            entity_id: Some(manifest.key.clone()),
            payload: json!({"pluginKey": manifest.key, "version": manifest.version}),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "installation": inst,
            "syncedSkills": synced_skills,
        })),
    ))
}

/// Shared teardown helper invoked by both personal (`lifecycle::uninstall_plugin`) and
/// enterprise (`enterprise::plugin_routes::delete_uninstall_plugin`) uninstall handlers so
/// persistent stdio processes, private state directories, and on-demand WhatsApp runtime are
/// always stopped and deleted cleanly.
pub(crate) async fn cleanup_persistent_plugin_on_uninstall(
    state: &AppState,
    repo: &Spec010PluginRepo,
    key: &str,
) {
    let manifest = repo
        .get_installation(key)
        .await
        .ok()
        .flatten()
        .and_then(|inst| serde_json::from_value::<PluginManifest>(inst.manifest).ok())
        .or_else(|| find_builtin_manifest(key));
    let uninstall_def = manifest
        .as_ref()
        .and_then(|m| m.connections.first())
        .cloned();
    let remove_tool = uninstall_def
        .as_ref()
        .and_then(|d| d.device_link.as_ref())
        .map(|dl| dl.remove_tool.as_str());

    if let Ok(conns) = repo.list_connections(Some(key)).await {
        for conn in conns {
            if let Some(mut spec) = botseat_plugins::mcp_client::build_persistent_connector_spec(
                conn.id,
                &conn.plugin_key,
                &conn.config,
                uninstall_def.as_ref(),
            ) {
                let spawn_spec = match crate::plugins::resolve_plugin_runtime_env_for_connection(
                    state,
                    manifest.as_ref(),
                    Some(&spec.env),
                )
                .await
                {
                    Ok(runtime_env) => {
                        spec.env.extend(runtime_env);
                        Some(&spec)
                    }
                    Err(err) => {
                        tracing::warn!(
                            connection_id = %conn.id,
                            plugin_key = %conn.plugin_key,
                            error = ?err,
                            "Runtime env resolution failed during plugin uninstall; skipping transient unregister spawn and wiping local state"
                        );
                        None
                    }
                };
                let _ = state
                    .connector_supervisor
                    .remove_state(
                        &spec.connection_id,
                        &spec.plugin_key,
                        remove_tool,
                        spawn_spec,
                    )
                    .await;
            }
            if let Err(err) = repo
                .cancel_pending_notifications_for_connection(conn.id, "plugin_uninstalled")
                .await
            {
                tracing::warn!(connection_id = %conn.id, error = %err, "Failed cancelling pending notifications during plugin uninstall");
            }
            state.plugins.purge_connection_leases(conn.id);
            if let Err(err) = repo
                .revoke_credential_approvals_for_connection(conn.id, "plugin_uninstalled")
                .await
            {
                tracing::warn!(connection_id = %conn.id, error = %err, "Failed revoking credential approvals during plugin uninstall");
            }
        }
    }
    if key == "whatsapp" {
        let runtime_root = state
            .connector_supervisor
            .plugin_state_root()
            .join("_runtime");
        botseat_plugins::connectors::whatsapp::remove_whatsapp_runtime(&runtime_root);
    } else if let Some(ref m) = manifest
        && !m.runtime_assets.is_empty()
    {
        if let Ok(all_inst) = repo.list_installations().await {
            let mut keep_keys = std::collections::BTreeSet::new();
            for other in all_inst {
                if other.plugin_key == key {
                    continue;
                }
                if let Ok(om) = serde_json::from_value::<PluginManifest>(other.manifest) {
                    keep_keys.extend(
                        botseat_plugins::package_cache::ManagedRuntimeCache::asset_source_keys(
                            &om.runtime_assets,
                        ),
                    );
                }
                if let Some(bm) = find_builtin_manifest(&other.plugin_key) {
                    keep_keys.extend(
                        botseat_plugins::package_cache::ManagedRuntimeCache::asset_source_keys(
                            &bm.runtime_assets,
                        ),
                    );
                }
            }
            botseat_plugins::package_cache::ManagedRuntimeCache::from_state_root(
                state.connector_supervisor.plugin_state_root(),
            )
            .remove_assets(&m.runtime_assets, &keep_keys);
        } else {
            tracing::warn!(
                plugin_key = %key,
                "Skipping managed runtime asset cleanup because list_installations failed"
            );
        }
    }
}

/// `DELETE /api/plugins/:key`
pub async fn uninstall_plugin(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(key): Path<String>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, Some(&key), PluginPolicyAction::UninstallPlugin)?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    cleanup_persistent_plugin_on_uninstall(&state, &repo, &key).await;
    let deleted = repo.uninstall_plugin(&key).await?;
    if !deleted {
        return Err(ApiError::not_found(
            "plugin_not_found",
            format!("Plugin '{key}' is not installed"),
        ));
    }

    let mut tx = state.pool.begin().await?;
    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::PLUGIN_UNINSTALLED.to_owned(),
            entity_id: Some(key.clone()),
            payload: json!({"pluginKey": key}),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();

    Ok(Json(json!({ "uninstalled": true, "pluginKey": key })))
}

/// `POST /api/plugins/:key/update`
pub async fn update_plugin(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(key): Path<String>,
    Json(manifest): Json<PluginManifest>,
) -> ApiResult<Json<Value>> {
    if manifest.key != key {
        return Err(ApiError::bad_request(
            "invalid_manifest",
            "Manifest key does not match URL plugin key",
        ));
    }
    state
        .plugins
        .check_policy(&auth, Some(&key), PluginPolicyAction::UpdatePlugin)?;
    let (_, Json(res)) = install_plugin(
        State(state),
        Extension(auth),
        Json(InstallPluginRequest {
            plugin_key: Some(key),
            manifest: Some(manifest),
            source_id: None,
        }),
    )
    .await?;
    Ok(Json(res))
}

/// `POST /api/plugins/:key/rollback`
pub async fn rollback_plugin(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(key): Path<String>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, Some(&key), PluginPolicyAction::RollbackPlugin)?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let current = repo.get_installation(&key).await?.ok_or_else(|| {
        ApiError::not_found("plugin_not_found", format!("Plugin '{key}' not installed"))
    })?;
    let prev_manifest = current
        .manifest
        .get("_previousManifest")
        .cloned()
        .ok_or_else(|| {
            ApiError::conflict(
                "rollback_unavailable",
                "No previous version snapshot available for rollback",
            )
        })?;
    let prev_version = current
        .manifest
        .get("_previousVersion")
        .and_then(Value::as_str)
        .unwrap_or("0.0.0")
        .to_owned();

    // Spec 010.6 (P1-6): Restore previous package archive, re-materialize install_path,
    // re-sync skills, and refresh non-builtin connection transport metadata.
    let restored_archive = repo
        .restore_previous_installation_package_archive(&key)
        .await?;
    let extra_files = match restored_archive.as_deref() {
        Some(bytes) => extract_extra_files_from_zip(bytes)?,
        None => BTreeMap::new(),
    };
    let (install_path, sha256) = if let Some(ref bytes) = restored_archive {
        let cache =
            PluginPackageCache::from_state_root(state.connector_supervisor.plugin_state_root());
        let mat = cache.materialize_zip(bytes)?;
        (mat.root_dir.display().to_string(), mat.sha256)
    } else {
        (
            format!("plugins/{key}"),
            sha256_hex_bytes(prev_manifest.to_string().as_bytes()),
        )
    };

    let rolled = PluginInstallation {
        version: prev_version,
        manifest: prev_manifest.clone(),
        install_path,
        sha256,
        updated_at: Utc::now(),
        ..current
    };
    repo.upsert_installation(&rolled).await?;

    if let Ok(parsed_prev) = serde_json::from_value::<PluginManifest>(prev_manifest) {
        let skills: Vec<(String, String, Option<String>, String)> = parsed_prev
            .skills
            .iter()
            .map(|s| {
                (
                    s.slug.clone(),
                    s.name.clone(),
                    s.description.clone(),
                    resolve_skill_content_from_files(s, &extra_files).unwrap_or_default(),
                )
            })
            .collect();
        let _ = repo.sync_plugin_skills(&key, &skills).await;
        if find_builtin_manifest(&key).is_none()
            && let Some(conn_def) = parsed_prev.connections.first()
            && let Ok(conns) = repo.list_connections(Some(&key)).await
        {
            for conn in conns {
                let mut next_cfg = conn.config.clone();
                apply_manifest_transport_to_conn_config(&key, conn_def, &mut next_cfg);
                let next_gen = next_cfg
                    .get("runtime_generation")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    + 1;
                next_cfg["runtime_generation"] = json!(next_gen);
                let _ = repo
                    .update_connection_state(
                        conn.id,
                        conn.status,
                        &next_cfg,
                        None,
                        conn.last_error.as_deref(),
                    )
                    .await;
            }
        }
    }

    Ok(Json(json!({ "rolledBack": true, "installation": rolled })))
}

/// `POST /api/plugins/sync`
pub async fn sync_plugins(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageSource)?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let installations = repo.list_installations().await?;
    Ok(Json(json!({ "synced": installations.len() })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvUpdateItem {
    pub action: String, // "keep" | "replace" | "clear"
    pub value: Option<String>,
}

/// `PUT /api/plugins/:key/environment`
pub async fn update_plugin_environment(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(key): Path<String>,
    Json(updates): Json<BTreeMap<String, EnvUpdateItem>>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, Some(&key), PluginPolicyAction::ConfigureConnection)?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let owner_key = format!("plugin:{key}");
    let other_names: BTreeSet<String> = repo
        .list_all_process_secret_names(Some(&owner_key))
        .await?
        .into_iter()
        .collect();

    let mut configured_keys = Vec::new();
    for (name, item) in updates {
        if other_names.contains(&name) {
            return Err(ApiError::conflict(
                "plugin_env_conflict",
                format!("Environment variable '{name}' conflicts with another plugin"),
            ));
        }
        match item.action.as_str() {
            "replace" => {
                let val = item.value.unwrap_or_default();
                repo.upsert_process_secret_encrypted(
                    &owner_key,
                    &name,
                    None,
                    true,
                    &state.config.auth_secret,
                    &val,
                )
                .await?;
                configured_keys.push(name);
            }
            "clear" => {
                repo.delete_process_secret(&owner_key, &name).await?;
            }
            _ => {
                configured_keys.push(name);
            }
        }
    }
    // Never echo secret values
    Ok(Json(
        json!({ "ok": true, "configuredKeys": configured_keys }),
    ))
}

/// `GET /api/plugins/:key/package`
pub async fn get_plugin_package(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthContext>,
    Path(key): Path<String>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let inst = repo.get_installation(&key).await?.ok_or_else(|| {
        ApiError::not_found("plugin_not_found", format!("Plugin '{key}' not installed"))
    })?;
    let files = if let Some(archive) = repo
        .get_installation_package_archive(&inst.plugin_key)
        .await?
    {
        let extra = extract_extra_files_from_zip(&archive)?;
        let map: BTreeMap<String, String> = extra
            .into_iter()
            .map(|(k, v)| (k, String::from_utf8_lossy(&v).into_owned()))
            .collect();
        map
    } else {
        builtin_plugin_package_files(&inst.plugin_key)
    };
    Ok(Json(json!({
        "pluginKey": inst.plugin_key,
        "version": inst.version,
        "sha256": inst.sha256,
        "installPath": inst.install_path,
        "manifest": inst.manifest,
        "files": files,
    })))
}

/// `GET /api/plugins/:key/export` (credential-free sanitized ZIP including supporting package files)
pub async fn export_plugin_zip(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthContext>,
    Path(key): Path<String>,
) -> ApiResult<Response> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let inst = repo.get_installation(&key).await?.ok_or_else(|| {
        ApiError::not_found("plugin_not_found", format!("Plugin '{key}' not installed"))
    })?;
    let manifest: PluginManifest = serde_json::from_value(inst.manifest).map_err(|e| {
        ApiError::bad_request("invalid_manifest", format!("Stored manifest invalid: {e}"))
    })?;
    let extra_files = match repo
        .get_installation_package_archive(&inst.plugin_key)
        .await?
    {
        Some(archive) => extract_extra_files_from_zip(&archive)?,
        None => BTreeMap::new(),
    };
    let zip_bytes = export_sanitized_zip(&manifest, &extra_files)?;
    let mut resp = (StatusCode::OK, zip_bytes).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    Ok(resp)
}

// -----------------------------------------------------------------------------
// Independent Plugin Drafts (`61 plugin_drafts`)
// -----------------------------------------------------------------------------

fn apply_manifest_transport_to_conn_config(
    plugin_key: &str,
    conn_def: &PluginConnectorDef,
    conn_config: &mut Value,
) {
    let Some(obj) = conn_config.as_object_mut() else {
        return;
    };
    if conn_def.persistent_state {
        obj.insert("persistentState".to_owned(), json!(true));
    } else {
        obj.remove("persistentState");
    }
    if find_builtin_manifest(plugin_key).is_none() {
        match conn_def.endpoint.as_deref().map(str::trim) {
            Some(ep) if !ep.is_empty() => {
                obj.insert("url".to_owned(), json!(ep));
            }
            _ => {
                obj.remove("url");
            }
        }
        match conn_def.command.as_deref().map(str::trim) {
            Some(cmd) if !cmd.is_empty() => {
                obj.insert("command".to_owned(), json!(cmd));
                obj.insert("args".to_owned(), json!(conn_def.args));
                if let Some(ref cwd) = conn_def.cwd {
                    obj.insert("cwd".to_owned(), json!(cwd));
                } else {
                    obj.remove("cwd");
                }
            }
            _ => {
                obj.remove("command");
                obj.remove("args");
                obj.remove("cwd");
            }
        }
    }
}

async fn persist_imported_draft(
    repo: &Spec010PluginRepo,
    source_kind: &str,
    imported: botseat_plugins::package_import::ImportedPluginPackage,
) -> ApiResult<Json<Value>> {
    let changes = if let Some(installed) = repo.get_installation(&imported.manifest.key).await?
        && let Ok(prev_manifest) = serde_json::from_value::<PluginManifest>(installed.manifest)
    {
        let prev_files = match repo
            .get_installation_package_archive(&imported.manifest.key)
            .await?
        {
            Some(bytes) => extract_extra_files_from_zip(&bytes).ok(),
            None => None,
        };
        package_changes_with_files(
            &prev_manifest,
            &imported.manifest,
            prev_files.as_ref(),
            Some(&imported.files),
        )
    } else {
        Vec::new()
    };

    let file_names: Vec<String> = imported.files.keys().cloned().collect();
    let now = Utc::now();
    let draft = PluginDraft {
        id: new_uuid_v7(),
        plugin_key: imported.manifest.key.clone(),
        source_kind: source_kind.to_owned(),
        manifest: serde_json::to_value(&imported.manifest).unwrap_or_else(|_| json!({})),
        archive_sha256: Some(imported.package_sha256),
        validation_errors: json!([]),
        status: "draft".to_owned(),
        created_at: now,
        updated_at: now,
    };
    repo.insert_draft(&draft).await?;
    repo.set_draft_package_archive(draft.id, Some(&imported.archive_bytes))
        .await?;

    Ok(Json(json!({
        "draft": draft,
        "format": imported.format,
        "warnings": imported.warnings,
        "files": file_names,
        "changes": changes,
    })))
}

/// `POST /api/plugin-drafts/archive` (raw ZIP body, strict ≤ 20 MiB + path/symlink/SHA-256 checks)
pub async fn create_draft_from_archive(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageDraft)?;
    if body.len() > MAX_PACKAGE_BYTES {
        return Err(ApiError::payload_too_large(
            "plugin_package_too_large",
            format!("Plugin archive exceeds {MAX_PACKAGE_BYTES} bytes"),
        ));
    }

    let repo = Spec010PluginRepo::new(state.pool.clone());
    let existing_envs = collect_existing_global_envs(&repo, None).await?;
    let imported = import_plugin_zip(&body, &existing_envs).map_err(|e| {
        if e.code() == "plugin_package_too_large" {
            ApiError::payload_too_large(e.code(), e.message())
        } else {
            ApiError::from(e)
        }
    })?;
    let payload = persist_imported_draft(&repo, "archive", imported).await?;
    Ok((StatusCode::CREATED, payload))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportDraftFilesRequest {
    pub files: BTreeMap<String, String>,
}

/// `POST /api/plugin-drafts/import`
pub async fn create_draft_from_import(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<ImportDraftFilesRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageDraft)?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let existing_envs = collect_existing_global_envs(&repo, None).await?;
    let byte_files: BTreeMap<String, Vec<u8>> = req
        .files
        .into_iter()
        .map(|(k, v)| (k, v.into_bytes()))
        .collect();
    let imported = import_plugin_files(byte_files, &existing_envs).map_err(|e| {
        if e.code() == "plugin_package_too_large" {
            ApiError::payload_too_large(e.code(), e.message())
        } else {
            ApiError::from(e)
        }
    })?;
    let payload = persist_imported_draft(&repo, "import", imported).await?;
    Ok((StatusCode::CREATED, payload))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportDraftUrlRequest {
    pub url: String,
}

/// `POST /api/plugin-drafts/url`
pub async fn create_draft_from_url(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<ImportDraftUrlRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageDraft)?;
    let parsed = botseat_plugins::url_guard::validate_self_hosted_endpoint(&req.url, true)?;
    let client = reqwest::Client::builder()
        .timeout(DEFAULT_HTTP_MCP_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| ApiError::unavailable("draft_fetch_failed", e.to_string()))?;
    let resp = client
        .get(parsed)
        .send()
        .await
        .map_err(|e| ApiError::unavailable("draft_fetch_failed", e.to_string()))?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "draft_fetch_failed",
            format!("URL returned {}", resp.status()),
        ));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| ApiError::unavailable("draft_fetch_failed", e.to_string()))?;
    if bytes.len() > MAX_PACKAGE_BYTES {
        return Err(ApiError::payload_too_large(
            "plugin_package_too_large",
            "Remote plugin package exceeds 20 MiB",
        ));
    }

    let repo = Spec010PluginRepo::new(state.pool.clone());
    let existing_envs = collect_existing_global_envs(&repo, None).await?;
    let imported = if bytes.starts_with(b"PK") {
        import_plugin_zip(&bytes, &existing_envs)?
    } else {
        let mut files = BTreeMap::new();
        files.insert("plugin.json".to_owned(), bytes.to_vec());
        import_plugin_files(files, &existing_envs)?
    };
    let payload = persist_imported_draft(&repo, "url", imported).await?;
    Ok((StatusCode::CREATED, payload))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDraftRequest {
    pub manifest: PluginManifest,
}

/// `PUT /api/plugin-drafts/:id`
pub async fn update_draft(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateDraftRequest>,
) -> ApiResult<Json<Value>> {
    state.plugins.check_policy(
        &auth,
        Some(&req.manifest.key),
        PluginPolicyAction::ManageDraft,
    )?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let existing_envs = collect_existing_global_envs(&repo, Some(&req.manifest.key)).await?;
    validate_manifest(&req.manifest, &existing_envs)?;
    let mval = serde_json::to_value(&req.manifest).unwrap_or_else(|_| json!({}));
    let updated = repo
        .update_draft(id, &mval, &json!([]), "draft")
        .await?
        .ok_or_else(|| ApiError::not_found("draft_not_found", "Plugin draft not found"))?;
    // Preserve attached non-manifest package files while updating plugin.json inside the archive
    let mut file_names: Vec<String> = Vec::new();
    let mut extra_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    if let Some(existing_archive) = repo.get_draft_package_archive(id).await? {
        extra_files = extract_extra_files_from_zip(&existing_archive)?;
        file_names = extra_files.keys().cloned().collect();
        let rebuilt = export_sanitized_zip(&req.manifest, &extra_files)?;
        repo.set_draft_package_archive(id, Some(&rebuilt)).await?;
    }
    let changes = if let Some(installed) = repo.get_installation(&req.manifest.key).await?
        && let Ok(prev_manifest) = serde_json::from_value::<PluginManifest>(installed.manifest)
    {
        let prev_files = match repo
            .get_installation_package_archive(&req.manifest.key)
            .await?
        {
            Some(bytes) => extract_extra_files_from_zip(&bytes).ok(),
            None => None,
        };
        package_changes_with_files(
            &prev_manifest,
            &req.manifest,
            prev_files.as_ref(),
            Some(&extra_files),
        )
    } else {
        Vec::new()
    };
    Ok(Json(json!({
        "draft": updated,
        "files": file_names,
        "changes": changes,
    })))
}

/// `DELETE /api/plugin-drafts/:id`
pub async fn delete_draft(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageDraft)?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    if !repo.delete_draft(id).await? {
        return Err(ApiError::not_found(
            "draft_not_found",
            "Plugin draft not found",
        ));
    }
    Ok(Json(json!({ "deleted": true })))
}

/// `POST /api/plugin-drafts/:id/install`
pub async fn install_draft(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let draft = repo
        .get_draft(id)
        .await?
        .ok_or_else(|| ApiError::not_found("draft_not_found", "Plugin draft not found"))?;
    let draft_archive = repo.get_draft_package_archive(id).await?;
    let manifest: PluginManifest = serde_json::from_value(draft.manifest).map_err(|e| {
        ApiError::bad_request("invalid_manifest", format!("Draft manifest invalid: {e}"))
    })?;
    let res = install_plugin_with_archive(
        state.clone(),
        auth,
        InstallPluginRequest {
            plugin_key: Some(manifest.key.clone()),
            manifest: Some(manifest),
            source_id: None,
        },
        draft_archive,
    )
    .await?;
    repo.delete_draft(id).await?;
    Ok(res)
}

/// `GET /api/plugin-drafts/:id/export`
pub async fn export_draft_zip(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let draft = repo
        .get_draft(id)
        .await?
        .ok_or_else(|| ApiError::not_found("draft_not_found", "Plugin draft not found"))?;
    let manifest: PluginManifest = serde_json::from_value(draft.manifest).map_err(|e| {
        ApiError::bad_request("invalid_manifest", format!("Draft manifest invalid: {e}"))
    })?;
    let extra_files = match repo.get_draft_package_archive(id).await? {
        Some(archive) => extract_extra_files_from_zip(&archive)?,
        None => BTreeMap::new(),
    };
    let zip_bytes = export_sanitized_zip(&manifest, &extra_files)?;
    let mut resp = (StatusCode::OK, zip_bytes).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    Ok(resp)
}

// -----------------------------------------------------------------------------
// Plugin Sources (`59 plugin_sources`)
// -----------------------------------------------------------------------------

/// `GET /api/plugin-sources`
pub async fn list_sources(
    State(state): State<AppState>,
    Extension(_auth): Extension<AuthContext>,
) -> ApiResult<Json<Value>> {
    let repo = Spec010PluginRepo::new(state.pool.clone());
    Ok(Json(json!({ "sources": repo.list_sources().await? })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertSourceRequest {
    pub name: String,
    pub kind: Option<String>,
    pub url: String,
    pub enabled: Option<bool>,
}

/// `POST /api/plugin-sources`
pub async fn create_source(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<UpsertSourceRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageSource)?;
    botseat_plugins::url_guard::validate_self_hosted_endpoint(&req.url, true)?;
    let now = Utc::now();
    let src = PluginSource {
        id: new_uuid_v7(),
        name: req.name,
        kind: req.kind.unwrap_or_else(|| "catalog".to_owned()),
        url: req.url,
        enabled: req.enabled.unwrap_or(true),
        last_synced_at: None,
        catalog_cache: json!([]),
        created_at: now,
        updated_at: now,
    };
    Spec010PluginRepo::new(state.pool.clone())
        .upsert_source(&src)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({ "source": src }))))
}

/// `PUT /api/plugin-sources/:id`
pub async fn update_source(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
    Json(req): Json<UpsertSourceRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageSource)?;
    botseat_plugins::url_guard::validate_self_hosted_endpoint(&req.url, true)?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let existing = repo
        .get_source(id)
        .await?
        .ok_or_else(|| ApiError::not_found("plugin_source_not_found", "Plugin source not found"))?;
    let updated = PluginSource {
        name: req.name,
        kind: req.kind.unwrap_or(existing.kind),
        url: req.url,
        enabled: req.enabled.unwrap_or(existing.enabled),
        updated_at: Utc::now(),
        ..existing
    };
    repo.upsert_source(&updated).await?;
    Ok(Json(json!({ "source": updated })))
}

/// `DELETE /api/plugin-sources/:id`
pub async fn delete_source(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageSource)?;
    if !Spec010PluginRepo::new(state.pool.clone())
        .delete_source(id)
        .await?
    {
        return Err(ApiError::not_found(
            "plugin_source_not_found",
            "Plugin source not found",
        ));
    }
    Ok(Json(json!({ "deleted": true })))
}

/// `POST /api/plugin-sources/:id/refresh`
pub async fn refresh_source(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageSource)?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let src = repo
        .get_source(id)
        .await?
        .ok_or_else(|| ApiError::not_found("plugin_source_not_found", "Plugin source not found"))?;
    let client = reqwest::Client::builder()
        .timeout(DEFAULT_HTTP_MCP_TIMEOUT)
        .build()
        .map_err(|e| ApiError::unavailable("source_refresh_failed", e.to_string()))?;
    let resp = client
        .get(&src.url)
        .send()
        .await
        .map_err(|e| ApiError::unavailable("source_refresh_failed", e.to_string()))?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "source_refresh_failed",
            format!("Plugin source returned {}", resp.status()),
        ));
    }
    let catalog: Value = resp
        .json()
        .await
        .map_err(|e| ApiError::bad_request("invalid_source_catalog", e.to_string()))?;
    let updated = repo
        .update_source_catalog(id, &catalog)
        .await?
        .ok_or_else(|| ApiError::not_found("plugin_source_not_found", "Plugin source not found"))?;
    Ok(Json(json!({ "source": updated })))
}

// -----------------------------------------------------------------------------
// Custom MCP-JSON Preview & Encrypted Import (`FP-071`, Requirement 2)
// -----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMcpPreviewRequest {
    pub raw_json: String,
}

/// `POST /api/plugins/custom-mcp/preview`
pub async fn preview_custom_mcp(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CustomMcpPreviewRequest>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ImportCustomMcp)?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let existing: BTreeSet<String> = repo
        .list_connections(None)
        .await?
        .into_iter()
        .map(|c| c.account_label.to_ascii_lowercase())
        .collect();
    let outcome = parse_custom_mcp_json(&req.raw_json, &existing);
    Ok(Json(
        serde_json::to_value(outcome.preview).unwrap_or_else(|_| json!({})),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMcpImportRequest {
    pub raw_json: String,
    #[serde(default)]
    pub confirm_stdio_execution: bool,
    #[serde(default)]
    pub selected_names: Option<Vec<String>>,
    #[serde(default)]
    pub skip_probe: bool,
}

/// `POST /api/plugins/custom-mcp`
pub async fn import_custom_mcp(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<CustomMcpImportRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ImportCustomMcp)?;
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let existing: BTreeSet<String> = repo
        .list_connections(None)
        .await?
        .into_iter()
        .map(|c| c.account_label.to_ascii_lowercase())
        .collect();

    let outcome = parse_custom_mcp_json(&req.raw_json, &existing);
    if !outcome.preview.errors.is_empty() {
        return Err(ApiError::bad_request(
            "custom_mcp_parse_error",
            "Custom MCP JSON contains syntax or validation errors",
        )
        .with_details(json!({ "errors": outcome.preview.errors })));
    }

    let selected: Vec<_> = outcome
        .payloads
        .into_iter()
        .filter(|p| {
            if let Some(ref names) = req.selected_names {
                names.contains(&p.name)
            } else {
                !p.disabled && !p.conflict
            }
        })
        .collect();

    ensure_stdio_confirmed(&selected, req.confirm_stdio_execution)?;
    if auth.space_type == SpaceType::Enterprise
        && selected
            .iter()
            .any(|s| s.transport == CustomMcpTransport::Stdio)
    {
        return Err(ApiError::forbidden(
            "enterprise_stdio_forbidden",
            "Enterprise space strictly forbids executing local stdio MCP subprocesses on the server",
        ));
    }

    let mut created_connections = Vec::new();
    let now = Utc::now();

    for srv in selected {
        let plugin_key = format!(
            "custom-mcp.{}",
            srv.name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                })
                .collect::<String>()
                .trim_matches('-')
        );
        let manifest = PluginManifest {
            schema_version: 1,
            key: plugin_key.clone(),
            version: "1.0.0".to_owned(),
            name: PluginLocalizedText {
                en: srv.name.clone(),
                zh_cn: Some(srv.name.clone()),
            },
            description: PluginLocalizedText {
                en: "Custom MCP server".to_owned(),
                zh_cn: Some("自定义 MCP 服务".to_owned()),
            },
            components: vec![ComponentKind::Mcp],
            icon_data_url: None,
            personal_mode_only: false,
            author: None,
            connections: vec![PluginConnectorDef {
                id: "custom".to_owned(),
                transport: match srv.transport {
                    CustomMcpTransport::Http => ConnectorTransport::Http,
                    CustomMcpTransport::Stdio => ConnectorTransport::Stdio,
                },
                auth: ConnectorAuth::None,
                oauth: None,
                endpoint: srv.url.clone(),
                headers: Default::default(),
                command: srv.command.clone(),
                args: srv.args.clone(),
                cwd: None,
                env: std::collections::BTreeMap::new(),
                persistent_state: false,
                setup: None,
                tools: Vec::new(),
                events: None,
                drafts: None,
                notifications: None,
                messaging: None,
                device_link: None,
                work_tracking: None,
                storage: None,
            }],
            skills: Vec::new(),
            setup_fields: Vec::new(),
            upstream: None,
            runtime_assets: Vec::new(),
        };

        let manifest_val = serde_json::to_value(&manifest).unwrap_or_else(|_| json!({}));
        let inst = PluginInstallation {
            id: new_uuid_v7(),
            plugin_key: plugin_key.clone(),
            version: "1.0.0".to_owned(),
            source_id: None,
            status: PluginInstallationStatus::Installed,
            manifest: manifest_val,
            install_path: format!("custom-mcp/{plugin_key}"),
            sha256: sha256_hex_bytes(srv.name.as_bytes()),
            created_at: now,
            updated_at: now,
        };
        repo.upsert_installation(&inst).await?;

        // Real probe (`initialize` + `tools/list`) unless explicitly skipped
        let mut status = PluginConnectionStatus::Disconnected;
        let mut visible_tools: Vec<DiscoveredMcpTool> = Vec::new();
        let mut last_error: Option<String> = None;

        if !req.skip_probe {
            match srv.transport {
                CustomMcpTransport::Http => {
                    if let Some(ref url) = srv.url {
                        match HttpMcpClient::new(
                            url.clone(),
                            srv.headers.clone(),
                            DEFAULT_HTTP_MCP_TIMEOUT,
                        ) {
                            Ok(client) => match client.initialize().await {
                                Ok(_) => match client.list_tools().await {
                                    Ok(tools) => {
                                        visible_tools = filter_bot_visible_tools(None, &tools);
                                        status = PluginConnectionStatus::Ready;
                                    }
                                    Err(e) => {
                                        status = PluginConnectionStatus::Error;
                                        last_error = Some(e.to_core_error().message().to_owned());
                                    }
                                },
                                Err(e) => {
                                    status = PluginConnectionStatus::Error;
                                    last_error = Some(e.to_core_error().message().to_owned());
                                }
                            },
                            Err(e) => {
                                status = PluginConnectionStatus::Error;
                                last_error = Some(e.to_core_error().message().to_owned());
                            }
                        }
                    }
                }
                CustomMcpTransport::Stdio => {
                    if let Some(ref cmd) = srv.command {
                        let client = StdioMcpClient::new(
                            cmd.clone(),
                            srv.args.clone(),
                            srv.env.clone(),
                            DEFAULT_HTTP_MCP_TIMEOUT,
                        );
                        match client.list_tools().await {
                            Ok(tools) => {
                                visible_tools = filter_bot_visible_tools(None, &tools);
                                status = PluginConnectionStatus::Ready;
                            }
                            Err(e) => {
                                status = PluginConnectionStatus::Error;
                                last_error = Some(e.to_core_error().message().to_owned());
                            }
                        }
                    }
                }
            }
        }

        let conn_id = new_uuid_v7();
        let conn = PluginConnection {
            id: conn_id,
            plugin_key: plugin_key.clone(),
            account_label: srv.name.clone(),
            status,
            config: json!({
                "ownerUserId": auth.user_id,
                "transport": srv.transport,
                "url": srv.url,
                "command": srv.command,
                "args": srv.args,
                "env_keys": srv.env.keys().collect::<Vec<_>>(),
                "header_keys": srv.headers.keys().collect::<Vec<_>>(),
                "tool_snapshot": visible_tools,
                "runtime_generation": 1,
            }),
            secrets_enc: None,
            device_link_state: None,
            poll_lease_owner: None,
            poll_lease_expires_at: None,
            last_error,
            created_at: now,
            updated_at: now,
        };
        repo.insert_connection(&conn).await?;
        // Encrypt env & headers into `plugin_connections.secrets_enc` (zero plaintext stored in config!)
        repo.set_connection_secrets(
            conn_id,
            &state.config.auth_secret,
            &json!({ "env": srv.env, "headers": srv.headers }),
        )
        .await?;

        let saved = repo.get_connection(conn_id).await?.unwrap_or(conn);
        created_connections.push(saved);
    }

    let mut tx = state.pool.begin().await?;
    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::PLUGIN_CUSTOM_MCP_ADDED.to_owned(),
            entity_id: None,
            payload: json!({ "count": created_connections.len() }),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "imported": created_connections.len(),
            "connections": created_connections,
        })),
    ))
}

async fn collect_existing_global_envs(
    repo: &Spec010PluginRepo,
    exclude_plugin_key: Option<&str>,
) -> ApiResult<BTreeSet<String>> {
    let mut envs: BTreeSet<String> = repo
        .list_all_process_secret_names(exclude_plugin_key.map(|k| format!("plugin:{k}")).as_deref())
        .await?
        .into_iter()
        .collect();
    for inst in repo.list_installations().await? {
        if exclude_plugin_key == Some(inst.plugin_key.as_str()) {
            continue;
        }
        if let Ok(m) = serde_json::from_value::<PluginManifest>(inst.manifest) {
            for f in m.setup_fields {
                if let Some(e) = f.environment {
                    envs.insert(e);
                }
            }
            for c in m.connections {
                if let Some(s) = c.setup {
                    for f in s.fields {
                        if let Some(e) = f.environment {
                            envs.insert(e);
                        }
                    }
                }
            }
        }
    }
    Ok(envs)
}

fn resolve_visible_connection_tools(conn: &PluginConnection) -> Vec<DiscoveredMcpTool> {
    if let Some(builtin_tools) = native_connection_tools(&conn.plugin_key, &conn.config) {
        let conn_def =
            find_builtin_manifest(&conn.plugin_key).and_then(|m| m.connections.into_iter().next());
        return filter_bot_visible_tools(conn_def.as_ref(), &builtin_tools);
    }
    conn.config
        .get("tool_snapshot")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod author_tests {
    use super::*;

    #[test]
    fn builtin_plugin_cards_expose_botseat_author() {
        let email = find_builtin_manifest("email").expect("built-in email plugin");
        let card = plugin_card(&email, false, &[], false, false, false);
        assert_eq!(card["author"], "BotSeat");
        assert_eq!(card["thirdParty"], false);
    }

    #[test]
    fn dingtalk_workspace_card_marks_connected_when_dws_is_connected() {
        let dt = find_builtin_manifest("dingtalk-workspace").expect("built-in dingtalk-workspace");
        let disconnected = plugin_card(&dt, true, &[], false, false, false);
        assert_eq!(disconnected["connected"], false);
        assert!(disconnected["connectionStatus"].is_null());

        let connected = plugin_card(&dt, true, &[], false, true, false);
        assert_eq!(connected["connected"], true);
        assert_eq!(connected["connectionStatus"], "ready");

        let uninstalled = plugin_card(&dt, false, &[], false, true, false);
        assert_eq!(uninstalled["connected"], false);
        assert!(uninstalled["connectionStatus"].is_null());
    }
}
