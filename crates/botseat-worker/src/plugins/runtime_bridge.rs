//! Production Spec 010 worker runtime wiring (`P0-2`):
//! 1. `LiveConnectorOutboundTransport`: real `OutboundTransport` over HTTP MCP or built-in connector dispatch.
//! 2. `Spec010BackgroundCoordinator`: periodic background driver invoked by `WorkerRuntime`
//!    coordinating `PluginNotificationDispatcher`, `ExternalDeliveryService::recover_expired`,
//!    `ExternalReminderService`, `PluginEventPoller`, `ExternalInboundPoller`, and `PluginWorkSyncer`.
//! 3. `PluginToolBridge` / `DbPluginToolBridge`: injects Bot-visible plugin tools (strictly filtered
//!    through `filter_bot_visible_tools` + `LazyToolCatalog` + `ToolPermissionGate`) into `NativeAgentLoop`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use botseat_core::enums::{
    ApprovalKind, ApprovalStatus, MessageSenderKind, MessageStatus, PluginConnectionStatus,
    PluginInstallationStatus, PluginInvocationStatus, SettingsNamespace, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{ApprovalRequest, PluginConnection, PluginInvocation};
use botseat_core::storage::{
    STORAGE_TOOL_DELETE, STORAGE_TOOL_LIST, STORAGE_TOOL_MKDIR, STORAGE_TOOL_MOVE,
    STORAGE_TOOL_READ, STORAGE_TOOL_SEARCH, STORAGE_TOOL_WRITE, StorageAccessDecision,
    StorageAccessRequest, StorageBotGrant, StorageCapabilities, StorageDenyReason,
    StorageOperation, StoragePermission, StorageTargetRef, canonical_storage_tool_name,
    evaluate_storage_bot_access, is_storage_tool_name,
};
use botseat_core::{
    CoreError, DefaultEnterprisePluginPolicyHook, EnterprisePluginPolicyHook, PluginPolicyAction,
    PluginPolicyRequest,
};
use botseat_db::{IdentityRepo, Spec005BotRepo, Spec010PluginRepo};
use botseat_plugins::connectors::dispatcher::{
    builtin_connector_tools, dispatch_builtin_connector_tool, native_connection_tools,
};
use botseat_plugins::connectors::{find_builtin_manifest, inject_observed_peers};
use botseat_plugins::dingtalk_runtime::DingTalkRuntime;
use botseat_plugins::external_messaging::ExternalMessageEnvelope;
use botseat_plugins::host_gate::{
    DiscoveredMcpTool, McpToolAnnotations, ToolInvocationContext, filter_bot_visible_tools,
};
use botseat_plugins::lazy_catalog::{CatalogToolEntry, LazyCatalogConfig, LazyToolCatalog};
use botseat_plugins::managed_catalog::{
    COMPOSIO_DEFAULT_API_BASE, COMPOSIO_PERSONAL_MCP_URL, ComposioConfig, ComposioConnector,
    ComposioMode, PIPEDREAM_DEFAULT_API_BASE, PIPEDREAM_DEFAULT_MCP_URL, PipedreamConfig,
    PipedreamConnector,
};
use botseat_plugins::manifest::{
    ConnectorAuth, ConnectorStorageDef, ConnectorTransport, PluginConnectorDef,
    PluginEventSourceKind, PluginManifest, ToolRisk, sha256_hex_bytes,
};
use botseat_plugins::mcp_client::{
    DEFAULT_HTTP_MCP_TIMEOUT, HttpMcpClient, McpCallResult, McpClientError, McpInitializeResult,
    McpTransport, StdioMcpClient, apply_persistent_connector_secrets,
    build_persistent_connector_spec, is_enterprise_whitelisted_persistent_connector,
    parse_mcp_call_json_content,
};
use botseat_plugins::openapi::{OpenApiAuthConfig, OpenApiExecutor, OpenApiParsedSpec};
use botseat_plugins::package_cache::{
    ManagedRuntimeCache, PluginPackageCache, build_template_vars_with_defaults,
    resolve_stdio_connector_launch_with_manifest, substitute_template,
};
use botseat_plugins::permission_gate::{ToolGateDecision, ToolPermissionGate, ToolPermissionMode};
use botseat_plugins::work_tracking::RawExternalWorkSession;
use botseat_plugins::{
    PersistentConnectorSupervisor, SupervisedConnectorTransport,
    has_enterprise_stdio_config_override, is_verified_enterprise_custom_installation,
};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tracing::warn;
use uuid::Uuid;

use crate::agent_loop::{AgentTurnConfig, ToolDescriptor};
use crate::plugins::oauth_tokens::{
    OAuthRejectionRecovery, load_connection_secrets, recover_rejected_oauth_token,
};
use crate::plugins::{
    ExternalDeliveryOutcome, ExternalDeliveryService, ExternalInboundPoller,
    ExternalReminderService, OutboundTransport, PluginEventPoller, PluginNotificationDispatcher,
    PluginWorkSyncer,
};

async fn resolve_worker_installed_package_root(
    supervisor: &PersistentConnectorSupervisor,
    repo: &Spec010PluginRepo,
    plugin_key: &str,
) -> Option<std::path::PathBuf> {
    if let Ok(Some(inst)) = repo.get_installation(plugin_key).await {
        let p = std::path::PathBuf::from(&inst.install_path);
        if p.is_absolute() && p.is_dir() && p.join(".package.json").is_file() {
            return Some(p);
        }
    }
    if let Ok(Some(archive)) = repo.get_installation_package_archive(plugin_key).await {
        let cache = PluginPackageCache::from_state_root(supervisor.plugin_state_root());
        if let Ok(mat) = cache.materialize_zip(&archive) {
            return Some(mat.root_dir);
        }
    }
    None
}

async fn resolve_worker_plugin_runtime_env(
    supervisor: &PersistentConnectorSupervisor,
    manifest: Option<&PluginManifest>,
    spec_env: Option<&BTreeMap<String, String>>,
) -> Result<BTreeMap<String, String>, CoreError> {
    let Some(m) = manifest else {
        return Ok(BTreeMap::new());
    };
    if m.runtime_assets.is_empty() || m.key == "whatsapp" {
        return Ok(BTreeMap::new());
    }
    let skip_ephemeral_https = std::env::var("BOTSEAT_TEST_DB_EPHEMERAL").as_deref() == Ok("1")
        && m.runtime_assets.iter().all(|a| {
            a.url.starts_with("https://")
                || a.sources.values().all(|s| s.url.starts_with("https://"))
        });
    if m.key == "signal" {
        return botseat_plugins::connectors::signal::resolve_signal_managed_runtime_env(
            supervisor.plugin_state_root(),
            &m.runtime_assets,
            spec_env,
            skip_ephemeral_https,
        )
        .await;
    }
    if skip_ephemeral_https {
        return Ok(BTreeMap::new());
    }
    let cache = ManagedRuntimeCache::from_state_root(supervisor.plugin_state_root());
    cache.resolve(&m.runtime_assets).await
}

async fn load_plugin_manifest(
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

async fn build_worker_stdio_client(
    supervisor: &PersistentConnectorSupervisor,
    repo: &Spec010PluginRepo,
    conn: &PluginConnection,
    conn_def: Option<&PluginConnectorDef>,
    secrets: &Value,
    timeout: std::time::Duration,
) -> Result<Option<StdioMcpClient>, CoreError> {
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
        resolve_worker_installed_package_root(supervisor, repo, &conn.plugin_key).await;
    let runtime_env =
        resolve_worker_plugin_runtime_env(supervisor, manifest.as_ref(), None).await?;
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
        StdioMcpClient::new(launch.command, launch.args, launch.env, timeout).with_cwd(launch.cwd),
    ))
}

fn resolve_worker_bearer_token(secrets: &Value) -> Option<&str> {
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

fn build_http_mcp_client_for_connection(
    conn: &PluginConnection,
    conn_def: Option<&PluginConnectorDef>,
    manifest: Option<&PluginManifest>,
    secrets: &Value,
) -> Result<Option<HttpMcpClient>, CoreError> {
    let resolve_candidate = |raw: &str| -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.contains("${") {
            let vars =
                build_template_vars_with_defaults(None, &conn.config, conn_def, manifest, secrets);
            let resolved = substitute_template(trimmed, &vars);
            if resolved.contains("${") || resolved.trim().is_empty() {
                return None;
            }
            Some(resolved)
        } else {
            Some(trimmed.to_owned())
        }
    };
    let endpoint_opt = conn
        .config
        .get("url")
        .or_else(|| conn.config.get("values").and_then(|v| v.get("MCP_URL")))
        .or_else(|| conn.config.get("values").and_then(|v| v.get("mcpUrl")))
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

    let headers = botseat_plugins::build_http_mcp_headers(conn_def, &conn.config, secrets);

    let client = HttpMcpClient::new(endpoint, headers, DEFAULT_HTTP_MCP_TIMEOUT)
        .map_err(|e| e.to_core_error())?;
    Ok(Some(client))
}

struct BuiltinConnectorTransport {
    plugin_key: String,
    values: Value,
    secrets: Value,
}

#[async_trait]
impl McpTransport for BuiltinConnectorTransport {
    async fn initialize(&self) -> Result<McpInitializeResult, McpClientError> {
        Ok(McpInitializeResult {
            protocol_version: "2025-03-26".to_owned(),
            server_name: Some(format!("botseat-connector:{}", self.plugin_key)),
            server_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            capabilities: json!({ "tools": {} }),
        })
    }

    async fn list_tools(&self) -> Result<Vec<DiscoveredMcpTool>, McpClientError> {
        builtin_connector_tools(&self.plugin_key)
            .map_err(|e| McpClientError::Transport(e.message().to_owned()))
    }

    async fn call_tool(
        &self,
        tool_name: &str,
        arguments: Value,
    ) -> Result<McpCallResult, McpClientError> {
        match dispatch_builtin_connector_tool(
            &self.plugin_key,
            tool_name,
            &arguments,
            &self.values,
            &self.secrets,
        )
        .await
        {
            Ok(content) => Ok(McpCallResult {
                raw: content.clone(),
                content,
                is_error: false,
            }),
            Err(err) if err.code() == "plugin_tool_not_found" => {
                Err(McpClientError::MethodNotFound(tool_name.to_owned()))
            }
            Err(err) => Err(McpClientError::Transport(format!(
                "{}: {}",
                err.code(),
                err.message()
            ))),
        }
    }
}

async fn is_enterprise_admitted_private_package(
    repo: &Spec010PluginRepo,
    plugin_key: &str,
) -> bool {
    let Ok(Some(inst)) = repo.get_installation(plugin_key).await else {
        return false;
    };
    is_verified_enterprise_custom_installation(&inst.install_path, &inst.manifest, &inst.sha256)
}

#[allow(clippy::too_many_arguments)]
async fn resolve_supervised_connector_transport(
    supervisor: &Arc<PersistentConnectorSupervisor>,
    repo: &Spec010PluginRepo,
    conn: &PluginConnection,
    conn_def: Option<&PluginConnectorDef>,
    manifest: Option<&PluginManifest>,
    secrets: &Value,
    allow_stdio: bool,
    timeout: std::time::Duration,
) -> Result<Option<SupervisedConnectorTransport>, CoreError> {
    let Some(mut spec) =
        build_persistent_connector_spec(conn.id, &conn.plugin_key, &conn.config, conn_def)
    else {
        return Ok(None);
    };
    let enterprise_admitted_pkg = !allow_stdio
        && !has_enterprise_stdio_config_override(&conn.config)
        && is_enterprise_admitted_private_package(repo, &conn.plugin_key).await;
    if !allow_stdio
        && !enterprise_admitted_pkg
        && !is_enterprise_whitelisted_persistent_connector(&spec.plugin_key, &spec.command)
    {
        return Err(CoreError::forbidden(
            "enterprise_stdio_forbidden",
            "Enterprise space strictly forbids executing local persistent stdio MCP connectors",
        ));
    }
    let plugin_root =
        resolve_worker_installed_package_root(supervisor, repo, &conn.plugin_key).await;
    // NEVER pass decrypted secrets into `build_template_vars` (persisted to `supervisor.json`);
    // instead inject them strictly into `spec.secret_env` (`#[serde(skip)]`, memory-only).
    let empty_secrets = json!({});
    let vars = build_template_vars_with_defaults(
        plugin_root.as_deref(),
        &conn.config,
        conn_def,
        manifest,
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
    for (k, v) in resolve_worker_plugin_runtime_env(supervisor, manifest, Some(&spec.env)).await? {
        spec.env.insert(k, v);
    }
    apply_persistent_connector_secrets(&mut spec, conn_def, secrets);
    if conn.plugin_key == botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY {
        if let Some(api_base) = conn
            .config
            .get("slackApiBaseUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var("BOTSEAT_SLACK_API_BASE_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
        {
            spec.env.insert("SLACK_API_BASE_URL".to_owned(), api_base);
        }
        if let Some(poll_ms) = conn.config.get("slackWatchPollMs").and_then(Value::as_u64) {
            spec.env
                .insert("SLACK_WATCH_POLL_MS".to_owned(), poll_ms.to_string());
        }
    }
    Ok(Some(SupervisedConnectorTransport::new(
        Arc::clone(supervisor),
        spec,
        timeout,
    )))
}

fn extract_raw_slack_expired_code(msg: &str) -> String {
    let trimmed = msg.trim();
    if botseat_plugins::connectors::slack::is_slack_session_expired_code(trimmed) {
        return trimmed.to_ascii_lowercase();
    }
    let lower = trimmed.to_ascii_lowercase();
    for code in [
        "token_revoked",
        "token_expired",
        "account_inactive",
        "not_authed",
        "ekm_access_denied",
        "org_login_required",
        "user_disabled",
        "team_access_not_granted",
        "invalid_cookie",
        "invalid_auth",
    ] {
        if lower.contains(code) {
            return code.to_owned();
        }
    }
    "invalid_auth".to_owned()
}

async fn mark_worker_slack_connection_expired(
    pool: &PgPool,
    supervisor: &PersistentConnectorSupervisor,
    wakeup: Option<&crate::runtime::WakeupCallback>,
    conn_id: Uuid,
    raw_reason: &str,
) {
    let repo = Spec010PluginRepo::new(pool.clone());
    let Ok(Some(conn)) = repo.get_connection(conn_id).await else {
        return;
    };
    let mut cfg = conn.config.clone();
    if !cfg.is_object() {
        cfg = json!({});
    }
    let safe_reason =
        botseat_plugins::redactor::redact_text(&extract_raw_slack_expired_code(raw_reason), &[]);
    cfg["sessionHealth"] = json!("expired");
    cfg["sessionExpiredReason"] = json!(safe_reason);
    cfg["sessionExpiredAt"] = json!(Utc::now().to_rfc3339());
    let friendly = format!(
        "Slack session expired ({safe_reason}). Reconnect using one-click Chrome import or paste updated xoxc/xoxd tokens."
    );
    let _ = supervisor
        .stop(
            &conn_id.to_string(),
            botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY,
        )
        .await;
    let _ = repo
        .update_connection_state(
            conn_id,
            PluginConnectionStatus::NeedsAuth,
            &cfg,
            None,
            Some(&friendly),
        )
        .await;
    if let Ok(mut tx) = pool.begin().await {
        let _ = botseat_db::EventLogRepo::append_in_tx(
            &mut tx,
            &botseat_core::models::NewEvent {
                topic: botseat_core::event_topics::PLUGIN_CONNECTION_DISCONNECTED.to_owned(),
                entity_id: Some(conn_id.to_string()),
                payload: json!({
                    "connectionId": conn_id,
                    "pluginKey": botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY,
                    "status": "needs_auth",
                    "reason": "session_expired",
                    "errorCode": safe_reason,
                }),
            },
        )
        .await;
        if tx.commit().await.is_ok()
            && let Some(cb) = wakeup
        {
            cb();
        }
    }
}

/// Number of consecutive background polling/discovery transport errors required before a `ready`
/// connection is automatically degraded to `error` (prevents flapping on single transient blips).
const CONSECUTIVE_RUNTIME_FAILURES_FOR_ERROR: u32 = 3;
/// Cooldown between automatic `tool_snapshot` discovery retries for a `ready` HTTP MCP connection.
const TOOL_SNAPSHOT_REFRESH_COOLDOWN_SECS: i64 = 60;

#[derive(Debug, Clone, PartialEq, Eq)]
enum RuntimeFailureDisposition {
    /// Definitive auth/credential failure: transition to `needs_auth` immediately.
    ImmediateNeedsAuth(String),
    /// Persistent transport/process/protocol failure in background loops: transition to `error`
    /// once consecutive failures reach `CONSECUTIVE_RUNTIME_FAILURES_FOR_ERROR`.
    ConsecutiveError(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolSnapshotRefreshOutcome {
    Skipped,
    Refreshed,
    Failed,
    Degraded,
}

fn collect_secret_strings<'a>(val: &'a Value, out: &mut Vec<&'a str>) {
    match val {
        Value::String(s) if !s.trim().is_empty() => out.push(s.as_str()),
        Value::Array(arr) => {
            for item in arr {
                collect_secret_strings(item, out);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                // Skip non-secret OAuth/metadata fields so common words like "bearer", "none",
                // "read", or issuer URLs are not masked as `[REDACTED]` inside error messages.
                if matches!(
                    k.as_str(),
                    "token_type"
                        | "scope"
                        | "issuer"
                        | "redirectUrl"
                        | "redirect_url"
                        | "tokenEndpoint"
                        | "token_endpoint"
                        | "expiresAt"
                        | "expires_at"
                        | "token_endpoint_auth_method"
                        | "client_id"
                        | "clientId"
                        | "client_name"
                        | "grant_types"
                        | "redirect_uris"
                        | "response_types"
                ) {
                    continue;
                }
                collect_secret_strings(v, out);
            }
        }
        _ => {}
    }
}

fn redact_with_connection_secrets(raw: &str, secrets: &Value) -> String {
    let mut secret_vals = Vec::new();
    collect_secret_strings(secrets, &mut secret_vals);
    botseat_plugins::redactor::redact_text(raw, &secret_vals)
}

fn extract_mcp_error_text(
    res: &botseat_plugins::mcp_client::McpCallResult,
    fallback: &str,
) -> String {
    res.content
        .as_array()
        .and_then(|a| a.first())
        .and_then(|i| i.get("text"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn is_known_auth_error_code(code: &str) -> bool {
    matches!(
        code,
        "slack_session_expired"
            | "wechat_session_expired"
            | "missing_email_password"
            | "email_auth_failed"
            | "imap_auth_failed"
            | "smtp_auth_failed"
            | "oauth_expired"
            | "storage_auth_expired"
            | "bitwarden_vault_unconfigured"
            | "bitwarden_auth_failed"
            | "onepassword_vault_unconfigured"
            | "onepassword_auth_failed"
            | "ha_unauthorized"
            | "codexhost_unauthorized"
            | "plugin_token_required"
            | "plugin_oauth_required"
    )
}

fn classify_runtime_connection_failure(
    plugin_key: &str,
    code: &str,
    message: &str,
    is_unauthorized_kind: bool,
) -> Option<RuntimeFailureDisposition> {
    let trimmed = message.trim();
    let msg = if trimmed.is_empty() { code } else { trimmed };
    let lower = msg.to_ascii_lowercase();

    // `BuiltinConnectorTransport` wraps inner CoreError as `mcp_transport_error` with message
    // `"<inner_code>: <inner_msg>"`; recover the inner code when present.
    let inner_code = if code == "mcp_transport_error" {
        msg.split_once(": ")
            .map(|(prefix, _)| prefix.trim())
            .filter(|p| {
                !p.is_empty()
                    && p.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            })
    } else {
        None
    };
    let is_auth_code =
        is_known_auth_error_code(code) || inner_code.is_some_and(is_known_auth_error_code);

    // Avoid broad English phrase matching on generic `plugin_tool_error` payloads (where a coding
    // or browser tool might legitimately echo a downstream site's "HTTP 401" text). Only match
    // explicit connector auth phrases on transport/connector-level errors or email/wechat/slack.
    let is_tool_output_error = code == "plugin_tool_error";
    let is_auth_msg = if is_tool_output_error {
        (plugin_key == "email"
            && (lower.contains("enter the mailbox password")
                || lower.contains("authenticationfailed")
                || lower.contains("authentication failed")))
            || (plugin_key == "wechat"
                && (lower.contains("session expired") || lower.contains("errcode\":-14")))
            || (plugin_key == botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY
                && botseat_plugins::connectors::slack::is_slack_session_expired_message(msg))
    } else {
        lower.contains("enter the mailbox password")
            || lower.contains("authenticationfailed")
            || lower.contains("authentication failed")
            || lower.contains("invalid credentials")
            || lower.contains("invalid_token")
            || lower.contains("invalid_grant")
            || lower.contains("token expired")
            || lower.contains("session expired")
            || lower.contains("http 401")
            || lower.contains("status 401")
            || lower.contains("401 unauthorized")
            || lower.contains("missing required credential")
            || (code == "missing_connector_config"
                && (lower.contains("token")
                    || lower.contains("password")
                    || lower.contains("api_key")))
    };

    if is_unauthorized_kind || is_auth_code || is_auth_msg {
        return Some(RuntimeFailureDisposition::ImmediateNeedsAuth(
            msg.to_owned(),
        ));
    }

    let is_persistent_runtime_err = matches!(
        code,
        "mcp_transport_error"
            | "plugin_event_batch_invalid"
            | "connector_transport_unavailable"
            | "missing_connector_config"
    ) || lower.contains("persistent connector process exited")
        || lower.contains("persistent connector stopped")
        || lower.contains("exited before answering 'initialize'");

    if is_persistent_runtime_err {
        return Some(RuntimeFailureDisposition::ConsecutiveError(msg.to_owned()));
    }

    None
}

async fn mark_connection_runtime_degraded(
    pool: &PgPool,
    supervisor: &PersistentConnectorSupervisor,
    wakeup: Option<&crate::runtime::WakeupCallback>,
    conn: &PluginConnection,
    secrets: &Value,
    next_status: PluginConnectionStatus,
    raw_reason: &str,
) {
    let safe_reason = redact_with_connection_secrets(raw_reason, secrets);
    let truncated: String = safe_reason.chars().take(400).collect();

    let repo = Spec010PluginRepo::new(pool.clone());
    let Ok(Some(current)) = repo.get_connection(conn.id).await else {
        return;
    };
    if current.status != PluginConnectionStatus::Ready {
        return;
    }

    let _ = supervisor
        .stop(&conn.id.to_string(), &conn.plugin_key)
        .await;
    if let Err(err) = repo
        .update_connection_state(
            conn.id,
            next_status,
            &current.config,
            None,
            Some(&truncated),
        )
        .await
    {
        warn!(
            connection_id = %conn.id,
            plugin_key = %conn.plugin_key,
            error = %err,
            "Failed persisting degraded runtime connection status"
        );
        return;
    }

    warn!(
        connection_id = %conn.id,
        plugin_key = %conn.plugin_key,
        next_status = %next_status.as_str(),
        reason = %truncated,
        "Plugin connection degraded from ready after runtime failure"
    );

    if let Ok(mut tx) = pool.begin().await {
        let _ = botseat_db::EventLogRepo::append_in_tx(
            &mut tx,
            &botseat_core::models::NewEvent {
                topic: botseat_core::event_topics::PLUGIN_CONNECTION_DISCONNECTED.to_owned(),
                entity_id: Some(conn.id.to_string()),
                payload: json!({
                    "connectionId": conn.id,
                    "pluginKey": conn.plugin_key,
                    "status": next_status.as_str(),
                    "reason": truncated,
                }),
            },
        )
        .await;
        if tx.commit().await.is_ok()
            && let Some(cb) = wakeup
        {
            cb();
        }
    }
}

async fn build_transport_for_connection_with_supervisor(
    supervisor: &Arc<PersistentConnectorSupervisor>,
    repo: &Spec010PluginRepo,
    conn: &PluginConnection,
    conn_def: Option<&PluginConnectorDef>,
    secrets: &Value,
    timeout: std::time::Duration,
    allow_stdio: bool,
) -> Option<Box<dyn McpTransport>> {
    let manifest = load_plugin_manifest(repo, &conn.plugin_key).await;
    if let Ok(Some(sup_transport)) = resolve_supervised_connector_transport(
        supervisor,
        repo,
        conn,
        conn_def,
        manifest.as_ref(),
        secrets,
        allow_stdio,
        timeout,
    )
    .await
    {
        return Some(Box::new(sup_transport));
    }
    if let Ok(Some(http)) =
        build_http_mcp_client_for_connection(conn, conn_def, manifest.as_ref(), secrets)
    {
        return Some(Box::new(http));
    }
    let allow_verified_stdio = allow_stdio
        || (!has_enterprise_stdio_config_override(&conn.config)
            && is_enterprise_admitted_private_package(repo, &conn.plugin_key).await);
    if allow_verified_stdio
        && let Ok(Some(stdio)) =
            build_worker_stdio_client(supervisor, repo, conn, conn_def, secrets, timeout).await
    {
        return Some(Box::new(stdio));
    }
    if find_builtin_manifest(&conn.plugin_key).is_some() {
        let values = conn
            .config
            .get("values")
            .cloned()
            .unwrap_or_else(|| json!({}));
        return Some(Box::new(BuiltinConnectorTransport {
            plugin_key: conn.plugin_key.clone(),
            values,
            secrets: secrets.clone(),
        }));
    }
    None
}

fn parse_work_sessions_response(content: &Value) -> Vec<RawExternalWorkSession> {
    let raw_val = content
        .get("sessions")
        .or_else(|| content.get("items"))
        .cloned()
        .unwrap_or_else(|| content.clone());
    if let Ok(sessions) = serde_json::from_value::<Vec<RawExternalWorkSession>>(raw_val.clone()) {
        return sessions;
    }
    let Some(arr) = raw_val.as_array() else {
        return Vec::new();
    };
    let icons = content.get("agentIcons").and_then(Value::as_object);
    arr.iter()
        .filter_map(|item| {
            let sid = item.get("sessionId").and_then(Value::as_str)?.trim();
            if sid.is_empty() {
                return None;
            }
            let ws = item
                .get("workspaceId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let title = item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(sid)
                .to_owned();
            let raw_status = item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("idle")
                .to_owned();
            let agent_type = item
                .get("agentType")
                .or_else(|| item.get("adapterName"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let icon_data_url = agent_type.as_deref().and_then(|at| {
                icons
                    .and_then(|m| m.get(at))
                    .and_then(|v| v.as_str().or_else(|| v.get("url").and_then(Value::as_str)))
                    .map(str::to_owned)
            });
            let flag = |k: &str| item.get(k).and_then(Value::as_bool).unwrap_or(false);
            let is_subagent = flag("isSubagent")
                || item
                    .get("origin")
                    .and_then(Value::as_str)
                    .is_some_and(|origin| origin.eq_ignore_ascii_case("subagent"));
            let is_blank = flag("isBlank") || flag("blank");
            let has_pending_question = flag("hasPendingQuestion") || flag("waiting");
            Some(RawExternalWorkSession {
                external_id: sid.to_owned(),
                scope_id: ws,
                title: Some(title),
                raw_status,
                has_pending_question,
                has_pending_permission: flag("hasPendingPermission"),
                has_error: flag("hasError"),
                is_subagent,
                is_blank,
                agent_type,
                agent_icon_data_url: icon_data_url,
                revision: item.get("revision").and_then(Value::as_u64).unwrap_or(0) as u32,
                extra: item.clone(),
            })
        })
        .collect()
}

async fn inject_db_peers_into_values(
    pool: &PgPool,
    connection_id: Uuid,
    plugin_key: &str,
    tool_name: &str,
    base_values: &Value,
) -> Result<Value, CoreError> {
    if plugin_key == "email" {
        let mut out = if base_values.is_object() {
            base_values.clone()
        } else {
            json!({})
        };
        if let Some(obj) = out.as_object_mut() {
            obj.insert(
                "BOTSEAT_PLUGIN_ACCOUNT_ID".to_owned(),
                json!(connection_id.to_string()),
            );
        }
        return Ok(out);
    }
    if !matches!(plugin_key, "wechat" | "feishu-bot" | "dingtalk-bot")
        || !matches!(
            tool_name,
            "list_peers" | "connection_status" | "deliver_notification"
        )
    {
        return Ok(base_values.clone());
    }
    let rows = Spec010PluginRepo::new(pool.clone())
        .list_external_chat_peers(connection_id)
        .await
        .map_err(|e| e.to_core_error())?;
    Ok(inject_observed_peers(
        base_values,
        plugin_key,
        &rows,
        Utc::now(),
    ))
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

/// Real `OutboundTransport` dispatching outbound external messages over configured HTTP MCP,
/// supervised persistent stdio, ordinary stdio, or built-in protocol clients (never fakes delivery).
pub struct LiveConnectorOutboundTransport {
    pool: PgPool,
    auth_secret: Vec<u8>,
    connector_supervisor: Arc<PersistentConnectorSupervisor>,
    allow_stdio: bool,
}

impl LiveConnectorOutboundTransport {
    pub fn new(pool: PgPool, auth_secret: Vec<u8>) -> Self {
        Self {
            pool,
            auth_secret,
            connector_supervisor: PersistentConnectorSupervisor::global(),
            allow_stdio: true,
        }
    }

    pub fn with_connector_supervisor(
        mut self,
        supervisor: Arc<PersistentConnectorSupervisor>,
    ) -> Self {
        self.connector_supervisor = supervisor;
        self
    }

    pub fn with_allow_stdio(mut self, allow_stdio: bool) -> Self {
        self.allow_stdio = allow_stdio;
        self
    }
}

#[async_trait]
impl OutboundTransport for LiveConnectorOutboundTransport {
    async fn deliver(
        &self,
        connection_id: Uuid,
        external_chat_id: &str,
        delivery_key: &str,
        payload: &Value,
    ) -> ExternalDeliveryOutcome {
        let repo = Spec010PluginRepo::new(self.pool.clone());
        let conn = match repo.get_connection(connection_id).await {
            Ok(Some(c)) => c,
            Ok(None) => {
                return ExternalDeliveryOutcome::Failed {
                    error: "plugin_connection_unavailable".to_owned(),
                };
            }
            Err(err) => {
                return ExternalDeliveryOutcome::Failed {
                    error: err.to_string(),
                };
            }
        };
        if conn.status != PluginConnectionStatus::Ready {
            return ExternalDeliveryOutcome::Failed {
                error: "plugin_connection_not_ready".to_owned(),
            };
        }

        let secrets = load_connection_secrets(&self.pool, &self.auth_secret, &conn).await;
        let conn_def = load_connector_def(&repo, &conn.plugin_key).await;
        let send_tool = conn_def
            .as_ref()
            .and_then(|d| d.messaging.as_ref())
            .map(|m| m.outbound.deliver_tool.clone())
            .unwrap_or_else(|| "send_message".to_owned());

        let degraded_payload = botseat_core::chat::degrade_outbound_payload(payload);
        let degraded_text = degraded_payload
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("");
        let wechat_ctx_tok = if conn.plugin_key == "wechat" {
            conn.config
                .get("_wechatContextTokens")
                .and_then(|m| m.get(external_chat_id))
                .and_then(|entry| {
                    entry
                        .get("token")
                        .and_then(Value::as_str)
                        .or_else(|| entry.as_str())
                })
                .map(str::trim)
                .filter(|s| !s.is_empty())
        } else {
            None
        };
        let mut args = json!({
            "chatId": external_chat_id,
            "receiveId": external_chat_id,
            "peerId": external_chat_id,
            "deliveryKey": delivery_key,
            "text": degraded_text,
            "payload": degraded_payload,
        });
        if let Some(ct) = wechat_ctx_tok
            && let Some(obj) = args.as_object_mut()
        {
            obj.insert("contextToken".to_owned(), json!(ct));
        }

        let Some(transport) = build_transport_for_connection_with_supervisor(
            &self.connector_supervisor,
            &repo,
            &conn,
            conn_def.as_ref(),
            &secrets,
            DEFAULT_HTTP_MCP_TIMEOUT,
            self.allow_stdio,
        )
        .await
        else {
            return ExternalDeliveryOutcome::Failed {
                error: "connector_transport_unavailable".to_owned(),
            };
        };

        match transport.call_tool(&send_tool, args).await {
            Ok(res) if !res.is_error => {
                let parsed = botseat_plugins::mcp_client::parse_mcp_call_json_content(&res);
                let provider_id = parsed
                    .get("messageId")
                    .or_else(|| parsed.get("providerMessageId"))
                    .and_then(Value::as_str)
                    .unwrap_or(delivery_key)
                    .to_owned();
                ExternalDeliveryOutcome::Delivered {
                    provider_message_id: provider_id,
                }
            }
            Ok(res) => ExternalDeliveryOutcome::Failed {
                error: redact_with_connection_secrets(&res.content.to_string(), &secrets),
            },
            Err(err) if matches!(err, McpClientError::Timeout(_)) => {
                ExternalDeliveryOutcome::TimeoutOrUnparseable {
                    reason: redact_with_connection_secrets(&format!("{err:?}"), &secrets),
                }
            }
            Err(err) => ExternalDeliveryOutcome::Failed {
                error: redact_with_connection_secrets(&format!("{err:?}"), &secrets),
            },
        }
    }
}

/// Report from a single periodic Spec 010 worker sweep.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Spec010PeriodicPassReport {
    pub notifications_delivered: usize,
    pub outbound_abandoned: u64,
    pub outbound_marked_uncertain: u64,
    pub reminders_sent: usize,
    pub event_connections_polled: usize,
    pub event_routines_triggered: usize,
    pub inbound_bindings_polled: usize,
    pub work_connections_synced: usize,
}

/// Unified Spec 010 background coordinator registered inside `WorkerRuntime`.
pub struct Spec010BackgroundCoordinator {
    pool: PgPool,
    auth_secret: Vec<u8>,
    event_poller: PluginEventPoller,
    inbound_poller: ExternalInboundPoller,
    delivery_service: ExternalDeliveryService,
    reminder_service: ExternalReminderService,
    work_syncer: PluginWorkSyncer,
    notification_dispatcher: PluginNotificationDispatcher,
    outbound_transport: LiveConnectorOutboundTransport,
    last_event_poll_at: std::sync::Mutex<BTreeMap<Uuid, chrono::DateTime<Utc>>>,
    last_tool_refresh_at: std::sync::Mutex<BTreeMap<Uuid, chrono::DateTime<Utc>>>,
    consecutive_failures: std::sync::Mutex<BTreeMap<Uuid, u32>>,
    enforce_event_poll_interval: bool,
    enterprise_id: Option<String>,
    policy_hook: Arc<dyn EnterprisePluginPolicyHook>,
    connector_supervisor: Arc<PersistentConnectorSupervisor>,
    long_poll_supervisor_active: std::sync::atomic::AtomicBool,
    wakeup: Option<crate::runtime::WakeupCallback>,
}

impl Spec010BackgroundCoordinator {
    pub fn new(pool: PgPool, worker_id: impl Into<String>, auth_secret: Vec<u8>) -> Self {
        let wid = worker_id.into();
        Self {
            event_poller: PluginEventPoller::new(pool.clone(), wid.clone()),
            inbound_poller: ExternalInboundPoller::new(pool.clone(), wid.clone()),
            delivery_service: ExternalDeliveryService::new(pool.clone(), wid.clone()),
            reminder_service: ExternalReminderService::new(pool.clone(), wid),
            work_syncer: PluginWorkSyncer::new(pool.clone()),
            notification_dispatcher: PluginNotificationDispatcher::new(
                pool.clone(),
                auth_secret.clone(),
            ),
            outbound_transport: LiveConnectorOutboundTransport::new(
                pool.clone(),
                auth_secret.clone(),
            ),
            last_event_poll_at: std::sync::Mutex::new(BTreeMap::new()),
            last_tool_refresh_at: std::sync::Mutex::new(BTreeMap::new()),
            consecutive_failures: std::sync::Mutex::new(BTreeMap::new()),
            enforce_event_poll_interval: true,
            enterprise_id: None,
            policy_hook: Arc::new(DefaultEnterprisePluginPolicyHook::new()),
            connector_supervisor: PersistentConnectorSupervisor::global(),
            long_poll_supervisor_active: std::sync::atomic::AtomicBool::new(false),
            wakeup: None,
            pool,
            auth_secret,
        }
    }

    pub fn with_wakeup(mut self, wakeup: Option<crate::runtime::WakeupCallback>) -> Self {
        self.inbound_poller = self.inbound_poller.with_wakeup(wakeup.clone());
        self.wakeup = wakeup;
        self
    }

    pub fn with_connector_supervisor(
        mut self,
        supervisor: Arc<PersistentConnectorSupervisor>,
    ) -> Self {
        self.notification_dispatcher = self
            .notification_dispatcher
            .with_connector_supervisor(Arc::clone(&supervisor));
        self.outbound_transport = self
            .outbound_transport
            .with_connector_supervisor(Arc::clone(&supervisor));
        self.connector_supervisor = supervisor;
        self
    }

    pub fn with_enterprise_policy(
        mut self,
        enterprise_id: Option<String>,
        policy_hook: Arc<dyn EnterprisePluginPolicyHook>,
    ) -> Self {
        let is_ent = enterprise_id.is_some();
        self.notification_dispatcher = self.notification_dispatcher.with_allow_stdio(!is_ent);
        self.outbound_transport = self.outbound_transport.with_allow_stdio(!is_ent);
        self.enterprise_id = enterprise_id;
        self.policy_hook = policy_hook;
        self
    }

    /// Allow deterministic tests to bypass wall-clock interval throttling between consecutive passes.
    pub fn with_event_poll_interval_enforced(mut self, enforce: bool) -> Self {
        self.enforce_event_poll_interval = enforce;
        self
    }

    fn clear_connection_runtime_failure(&self, conn_id: Uuid) {
        self.consecutive_failures
            .lock()
            .expect("consecutive_failures")
            .remove(&conn_id);
    }

    fn clear_connection_runtime_caches(&self, conn_id: Uuid) {
        self.clear_connection_runtime_failure(conn_id);
        self.last_tool_refresh_at
            .lock()
            .expect("last_tool_refresh_at")
            .remove(&conn_id);
        self.last_event_poll_at
            .lock()
            .expect("last_event_poll_at")
            .remove(&conn_id);
    }

    /// Record a runtime failure on a `ready` connection and transition it to `needs_auth` or
    /// `error` when appropriate. Returns `true` if the connection was transitioned out of `ready`.
    async fn record_connection_runtime_failure(
        &self,
        conn: &PluginConnection,
        secrets: &Value,
        code: &str,
        message: &str,
        is_unauthorized_kind: bool,
    ) -> bool {
        let Some(disposition) = classify_runtime_connection_failure(
            &conn.plugin_key,
            code,
            message,
            is_unauthorized_kind,
        ) else {
            return false;
        };
        match disposition {
            RuntimeFailureDisposition::ImmediateNeedsAuth(reason) => {
                // A rejected OAuth token is refreshed once before asking the user to sign in.
                let reason = match recover_rejected_oauth_token(
                    &self.pool,
                    &self.auth_secret,
                    conn,
                    secrets,
                )
                .await
                {
                    // The next pass rebuilds its client with the refreshed token.
                    OAuthRejectionRecovery::Refreshed(_) => {
                        self.clear_connection_runtime_caches(conn.id);
                        return false;
                    }
                    OAuthRejectionRecovery::Temporary(_) => return false,
                    // The rejected grant already moved the connection to `needs_auth`.
                    OAuthRejectionRecovery::ReauthorizationRequired(_) => {
                        self.clear_connection_runtime_caches(conn.id);
                        return true;
                    }
                    OAuthRejectionRecovery::NotApplicable => reason,
                };
                self.clear_connection_runtime_caches(conn.id);
                mark_connection_runtime_degraded(
                    &self.pool,
                    &self.connector_supervisor,
                    self.wakeup.as_ref(),
                    conn,
                    secrets,
                    PluginConnectionStatus::NeedsAuth,
                    &reason,
                )
                .await;
                true
            }
            RuntimeFailureDisposition::ConsecutiveError(reason) => {
                let count = {
                    let mut map = self
                        .consecutive_failures
                        .lock()
                        .expect("consecutive_failures");
                    let entry = map.entry(conn.id).or_insert(0);
                    *entry += 1;
                    *entry
                };
                if count >= CONSECUTIVE_RUNTIME_FAILURES_FOR_ERROR {
                    self.clear_connection_runtime_caches(conn.id);
                    mark_connection_runtime_degraded(
                        &self.pool,
                        &self.connector_supervisor,
                        self.wakeup.as_ref(),
                        conn,
                        secrets,
                        PluginConnectionStatus::Error,
                        &reason,
                    )
                    .await;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Automatically discover and persist `tool_snapshot` for `ready` remote HTTP MCP connections
    /// whose snapshot is missing/empty (for example after an OutcomeGo archive import).
    /// Also transitions the connection to `needs_auth` / `error` if probing fails.
    async fn maybe_refresh_missing_http_tool_snapshot(
        &self,
        repo: &Spec010PluginRepo,
        conn: &PluginConnection,
        conn_def: Option<&PluginConnectorDef>,
        secrets: &Value,
        now: chrono::DateTime<Utc>,
    ) -> ToolSnapshotRefreshOutcome {
        if native_connection_tools(&conn.plugin_key, &conn.config).is_some() {
            return ToolSnapshotRefreshOutcome::Skipped;
        }
        let has_tools = conn
            .config
            .get("tool_snapshot")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty());
        let already_synced_empty = conn
            .config
            .get("toolSnapshotSyncedAt")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
            && conn
                .config
                .get("tool_snapshot")
                .is_some_and(Value::is_array);
        if has_tools || already_synced_empty {
            return ToolSnapshotRefreshOutcome::Skipped;
        }
        let is_http_mcp = conn_def.is_some_and(|d| d.transport == ConnectorTransport::Http)
            || conn
                .config
                .get("url")
                .or_else(|| conn.config.get("values").and_then(|v| v.get("MCP_URL")))
                .or_else(|| conn.config.get("values").and_then(|v| v.get("mcpUrl")))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
        if !is_http_mcp {
            return ToolSnapshotRefreshOutcome::Skipped;
        }
        if self.enforce_event_poll_interval {
            let last = self
                .last_tool_refresh_at
                .lock()
                .expect("last_tool_refresh_at")
                .get(&conn.id)
                .copied();
            if last.is_some_and(|prev| {
                now.signed_duration_since(prev).num_seconds() < TOOL_SNAPSHOT_REFRESH_COOLDOWN_SECS
            }) {
                return ToolSnapshotRefreshOutcome::Skipped;
            }
        }
        self.last_tool_refresh_at
            .lock()
            .expect("last_tool_refresh_at")
            .insert(conn.id, now);

        let requires_auth = conn_def.is_some_and(|d| d.auth != ConnectorAuth::None);
        let endpoint_uses_template = conn_def
            .and_then(|d| d.endpoint.as_deref())
            .is_some_and(|ep| ep.contains("${"));
        let effective_headers =
            botseat_plugins::build_http_mcp_headers(conn_def, &conn.config, secrets);
        let static_header_count = conn_def.map(|d| d.headers.len()).unwrap_or(0);
        let has_dynamic_auth_headers = effective_headers.len() > static_header_count
            || secrets
                .get("headers")
                .and_then(Value::as_object)
                .is_some_and(|h| !h.is_empty());
        if requires_auth
            && !endpoint_uses_template
            && resolve_worker_bearer_token(secrets).is_none()
            && !has_dynamic_auth_headers
        {
            self.clear_connection_runtime_caches(conn.id);
            mark_connection_runtime_degraded(
                &self.pool,
                &self.connector_supervisor,
                self.wakeup.as_ref(),
                conn,
                secrets,
                PluginConnectionStatus::NeedsAuth,
                "Authentication credentials are missing; reconnect this plugin to refresh its tools.",
            )
            .await;
            return ToolSnapshotRefreshOutcome::Degraded;
        }

        let manifest = load_plugin_manifest(repo, &conn.plugin_key).await;
        let client = match build_http_mcp_client_for_connection(
            conn,
            conn_def,
            manifest.as_ref(),
            secrets,
        ) {
            Ok(Some(c)) => c,
            Ok(None) => return ToolSnapshotRefreshOutcome::Skipped,
            Err(err) => {
                let degraded = self
                    .record_connection_runtime_failure(
                        conn,
                        secrets,
                        err.code(),
                        err.message(),
                        matches!(err, CoreError::Unauthorized { .. }),
                    )
                    .await;
                return if degraded {
                    ToolSnapshotRefreshOutcome::Degraded
                } else {
                    ToolSnapshotRefreshOutcome::Failed
                };
            }
        };

        let probe_res: Result<Vec<DiscoveredMcpTool>, CoreError> = async {
            client.initialize().await.map_err(|e| e.to_core_error())?;
            client.list_tools().await.map_err(|e| e.to_core_error())
        }
        .await;

        match probe_res {
            Ok(discovered) => {
                let visible = filter_bot_visible_tools(conn_def, &discovered);
                // Re-fetch current DB row before persisting so we never resurrect a connection
                // that was disconnected/reconfigured while `initialize`/`list_tools` was in flight.
                let Ok(Some(current)) = repo.get_connection(conn.id).await else {
                    return ToolSnapshotRefreshOutcome::Skipped;
                };
                if current.status != PluginConnectionStatus::Ready {
                    return ToolSnapshotRefreshOutcome::Degraded;
                }
                let mut cfg = current.config;
                if !cfg.is_object() {
                    cfg = json!({});
                }
                cfg["tool_snapshot"] = serde_json::to_value(&visible).unwrap_or_else(|_| json!([]));
                cfg["toolSnapshotSyncedAt"] = json!(now.to_rfc3339());
                self.clear_connection_runtime_failure(conn.id);
                if let Err(err) = repo
                    .update_connection_state(
                        conn.id,
                        PluginConnectionStatus::Ready,
                        &cfg,
                        None,
                        None,
                    )
                    .await
                {
                    warn!(
                        connection_id = %conn.id,
                        plugin_key = %conn.plugin_key,
                        error = %err,
                        "Failed persisting auto-discovered HTTP MCP tool_snapshot"
                    );
                } else if let Some(cb) = self.wakeup.as_ref() {
                    cb();
                }
                ToolSnapshotRefreshOutcome::Refreshed
            }
            Err(err) => {
                let safe_err = redact_with_connection_secrets(err.message(), secrets);
                warn!(
                    connection_id = %conn.id,
                    plugin_key = %conn.plugin_key,
                    code = %err.code(),
                    error = %safe_err,
                    "Auto-discovery of missing HTTP MCP tool_snapshot failed"
                );
                let degraded = self
                    .record_connection_runtime_failure(
                        conn,
                        secrets,
                        err.code(),
                        err.message(),
                        matches!(err, CoreError::Unauthorized { .. }),
                    )
                    .await;
                if degraded {
                    ToolSnapshotRefreshOutcome::Degraded
                } else {
                    ToolSnapshotRefreshOutcome::Failed
                }
            }
        }
    }

    /// Execute one long-poll cycle for a single `events.longPoll == true` connection (used by
    /// both `spawn_long_poll_supervisor` and deterministic integration tests).
    pub async fn poll_long_poll_connection_once(
        &self,
        conn: &PluginConnection,
        wait_seconds: u64,
        now: chrono::DateTime<Utc>,
    ) -> Result<crate::plugins::PollEventsOutcome, CoreError> {
        let repo = Spec010PluginRepo::new(self.pool.clone());
        let Some(conn_def) = load_connector_def(&repo, &conn.plugin_key).await else {
            return Err(CoreError::not_found(
                "connector_not_found",
                format!("No connector manifest found for '{}'", conn.plugin_key),
            ));
        };
        let Some(ref ev_def) = conn_def.events else {
            return Err(CoreError::validation(
                "events_not_declared",
                format!("Connector '{}' does not declare events", conn.plugin_key),
            ));
        };
        if let Some(ref eid) = self.enterprise_id {
            let owner = conn
                .config
                .get("ownerUserId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let req = PluginPolicyRequest::new(
                SpaceType::Enterprise,
                Some(eid.clone()),
                owner.to_owned(),
                Some(conn.plugin_key.clone()),
                PluginPolicyAction::InvokeTool,
            );
            self.policy_hook.authorize(&req)?;
        }
        let secrets = load_connection_secrets(&self.pool, &self.auth_secret, conn).await;
        let Some(transport) = build_transport_for_connection_with_supervisor(
            &self.connector_supervisor,
            &repo,
            conn,
            Some(&conn_def),
            &secrets,
            std::time::Duration::from_secs(30),
            self.enterprise_id.is_none(),
        )
        .await
        else {
            return Err(CoreError::unavailable(
                "connector_transport_unavailable",
                format!("No transport available for '{}'", conn.plugin_key),
            ));
        };
        let source_str = match ev_def.source {
            PluginEventSourceKind::Email => "email",
            PluginEventSourceKind::Plugin => "plugin",
        };
        let res = self
            .event_poller
            .poll_connection_once_with_wait(
                conn.id,
                &conn.plugin_key,
                &conn.account_label,
                source_str,
                &ev_def.poll_tool,
                wait_seconds.min(20),
                transport.as_ref(),
                now,
            )
            .await;
        if let Err(ref err) = res
            && conn.plugin_key == botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY
            && (err.code() == "slack_session_expired"
                || botseat_plugins::connectors::slack::is_slack_session_expired_message(
                    err.message(),
                ))
        {
            mark_worker_slack_connection_expired(
                &self.pool,
                &self.connector_supervisor,
                self.wakeup.as_ref(),
                conn.id,
                err.message(),
            )
            .await;
        }
        res
    }

    /// Spawn a dedicated long-poll supervisor (`Spec 010.5`, `FP-101`):
    /// maintains one independent cancellable Tokio task per ready `events.longPoll == true`
    /// connection so 20-second long-polls never block periodic sweeps or other connections.
    pub fn spawn_long_poll_supervisor(
        self: Arc<Self>,
        cancel: tokio_util::sync::CancellationToken,
        allow_background: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> tokio::task::JoinHandle<()> {
        self.long_poll_supervisor_active
            .store(true, std::sync::atomic::Ordering::Release);
        tokio::spawn(async move {
            let mut active: HashMap<Uuid, (u64, tokio_util::sync::CancellationToken)> =
                HashMap::new();
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        for (_, (_, tok)) in active.drain() {
                            tok.cancel();
                        }
                        self.long_poll_supervisor_active
                            .store(false, std::sync::atomic::Ordering::Release);
                        break;
                    }
                    _ = ticker.tick() => {
                        if !allow_background() {
                            for (_, (_, tok)) in active.drain() {
                                tok.cancel();
                            }
                            continue;
                        }
                        let repo = Spec010PluginRepo::new(self.pool.clone());
                        let Ok(conns) = repo.list_connections(None).await else {
                            continue;
                        };
                        let mut wanted: HashMap<Uuid, (PluginConnection, u64)> = HashMap::new();
                        for conn in conns {
                            if conn.status != PluginConnectionStatus::Ready {
                                continue;
                            }
                            let Some(conn_def) = load_connector_def(&repo, &conn.plugin_key).await else {
                                continue;
                            };
                            if !conn_def.events.as_ref().is_some_and(|e| e.long_poll) {
                                continue;
                            }
                            if let Some(ref eid) = self.enterprise_id {
                                let owner = conn
                                    .config
                                    .get("ownerUserId")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default();
                                let req = PluginPolicyRequest::new(
                                    SpaceType::Enterprise,
                                    Some(eid.clone()),
                                    owner.to_owned(),
                                    Some(conn.plugin_key.clone()),
                                    PluginPolicyAction::InvokeTool,
                                );
                                if self.policy_hook.authorize(&req).is_err() {
                                    continue;
                                }
                            }
                            let runtime_gen = conn
                                .config
                                .get("runtime_generation")
                                .and_then(Value::as_u64)
                                .unwrap_or(1);
                            wanted.insert(conn.id, (conn, runtime_gen));
                        }

                        // Cancel tasks for connections that disconnected, were deleted, or changed generation
                        active.retain(|cid, (runtime_gen, tok)| {
                            let keep = wanted.get(cid).is_some_and(|(_, wg)| wg == runtime_gen);
                            if !keep {
                                tok.cancel();
                            }
                            keep
                        });

                        // Spawn one task per newly ready long-poll connection
                        for (cid, (conn, runtime_gen)) in wanted {
                            if active.contains_key(&cid) {
                                continue;
                            }
                            let conn_tok = cancel.child_token();
                            active.insert(cid, (runtime_gen, conn_tok.clone()));
                            let coord = Arc::clone(&self);
                            let allow_bg = Arc::clone(&allow_background);
                            tokio::spawn(async move {
                                let mut backoff_secs = 2u64;
                                loop {
                                    if conn_tok.is_cancelled() {
                                        break;
                                    }
                                    if !allow_bg() {
                                        tokio::select! {
                                            _ = conn_tok.cancelled() => break,
                                            _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => continue,
                                        }
                                    }
                                    let poll_fut = coord.poll_long_poll_connection_once(
                                        &conn,
                                        20,
                                        Utc::now(),
                                    );
                                    let outcome = tokio::select! {
                                        _ = conn_tok.cancelled() => break,
                                        res = poll_fut => res,
                                    };
                                    match outcome {
                                        Ok(crate::plugins::PollEventsOutcome::Dispatched { .. }) => {
                                            coord.clear_connection_runtime_failure(conn.id);
                                            backoff_secs = 2;
                                        }
                                        Ok(crate::plugins::PollEventsOutcome::LeaseHeldByOther) => {
                                            tokio::select! {
                                                _ = conn_tok.cancelled() => break,
                                                _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
                                            }
                                        }
                                        Ok(crate::plugins::PollEventsOutcome::QuietBackoffUntil(_)) => {
                                            coord.clear_connection_runtime_failure(conn.id);
                                            tokio::select! {
                                                _ = conn_tok.cancelled() => break,
                                                _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
                                            }
                                        }
                                        Err(err) if err.code() == "slack_session_expired" => {
                                            warn!(
                                                connection_id = %conn.id,
                                                plugin_key = %conn.plugin_key,
                                                "Slack session expired during long-poll; connection transitioned to needs_auth"
                                            );
                                            break;
                                        }
                                        Err(err)
                                            if matches!(err, CoreError::Forbidden { .. }) =>
                                        {
                                            warn!(
                                                connection_id = %conn.id,
                                                plugin_key = %conn.plugin_key,
                                                code = %err.code(),
                                                "Long-poll skipped because enterprise plugin policy denied access"
                                            );
                                            break;
                                        }
                                        Err(err) => {
                                            let repo = Spec010PluginRepo::new(coord.pool.clone());
                                            let secs = repo
                                                .decrypt_connection_secrets(&conn, &coord.auth_secret)
                                                .await
                                                .unwrap_or_else(|_| json!({}));
                                            let safe_err =
                                                redact_with_connection_secrets(err.message(), &secs);
                                            warn!(
                                                connection_id = %conn.id,
                                                plugin_key = %conn.plugin_key,
                                                code = %err.code(),
                                                error = %safe_err,
                                                backoff_secs,
                                                "Long-poll event cycle failed; backing off"
                                            );
                                            if coord
                                                .record_connection_runtime_failure(
                                                    &conn,
                                                    &secs,
                                                    err.code(),
                                                    err.message(),
                                                    matches!(err, CoreError::Unauthorized { .. }),
                                                )
                                                .await
                                            {
                                                break;
                                            }
                                            tokio::select! {
                                                _ = conn_tok.cancelled() => break,
                                                _ = tokio::time::sleep(std::time::Duration::from_secs(backoff_secs)) => {}
                                            }
                                            backoff_secs = (backoff_secs * 2).min(15);
                                        }
                                    }
                                }
                            });
                        }
                    }
                }
            }
        })
    }

    /// Execute one non-blocking sweep across all Spec 010 background responsibilities.
    pub async fn run_periodic_pass(&self) -> Result<Spec010PeriodicPassReport, CoreError> {
        let now = Utc::now();
        let mut report = Spec010PeriodicPassReport::default();

        // 1. Outbound plugin notifications (`35 outbox_deliveries` topic = 'plugin_notification')
        match self.notification_dispatcher.run_tick(now).await {
            Ok(tick) => {
                report.notifications_delivered = tick.delivered;
            }
            Err(err) => {
                warn!(error = %err, "Spec 010 notification dispatcher tick error");
            }
        }

        // 2. Crash/lease-expiry recovery for `69 external_outbound_deliveries` (`sending` -> `uncertain`)
        match self.delivery_service.recover_expired().await {
            Ok((abandoned, uncertain)) => {
                report.outbound_abandoned = abandoned;
                report.outbound_marked_uncertain = uncertain;
            }
            Err(err) => {
                warn!(error = %err, "Spec 010 outbound delivery recovery error");
            }
        }

        // 3. Daily 24h reply-window renewal reminders
        match self
            .reminder_service
            .run_tick(now, &self.outbound_transport)
            .await
        {
            Ok(sent) => {
                report.reminders_sent = sent;
            }
            Err(err) => {
                warn!(error = %err, "Spec 010 external reminder tick error");
            }
        }

        // 4. Generic plugin event polling + declarative work item sync on ready connections
        //    (covers both Remote HTTP MCP endpoints and native built-in connectors like HA & CodexHost)
        let repo = Spec010PluginRepo::new(self.pool.clone());
        let connections = repo
            .list_connections(None)
            .await
            .map_err(|e| e.to_core_error())?;

        // Prune stale in-memory throttle/failure entries for deleted or non-ready connections so
        // reconnected connections start with a clean slate and immediate tool discovery.
        let ready_ids: std::collections::HashSet<Uuid> = connections
            .iter()
            .filter(|c| c.status == PluginConnectionStatus::Ready)
            .map(|c| c.id)
            .collect();
        self.consecutive_failures
            .lock()
            .expect("consecutive_failures")
            .retain(|id, _| ready_ids.contains(id));
        self.last_tool_refresh_at
            .lock()
            .expect("last_tool_refresh_at")
            .retain(|id, _| ready_ids.contains(id));
        self.last_event_poll_at
            .lock()
            .expect("last_event_poll_at")
            .retain(|id, _| ready_ids.contains(id));

        let mut degraded_in_pass: std::collections::HashSet<Uuid> =
            std::collections::HashSet::new();

        for conn in &connections {
            if conn.status != PluginConnectionStatus::Ready {
                continue;
            }
            let secrets = load_connection_secrets(&self.pool, &self.auth_secret, conn).await;
            let conn_def_opt = load_connector_def(&repo, &conn.plugin_key).await;
            match self
                .maybe_refresh_missing_http_tool_snapshot(
                    &repo,
                    conn,
                    conn_def_opt.as_ref(),
                    &secrets,
                    now,
                )
                .await
            {
                ToolSnapshotRefreshOutcome::Degraded => {
                    degraded_in_pass.insert(conn.id);
                    continue;
                }
                ToolSnapshotRefreshOutcome::Failed => {
                    // Avoid double-counting consecutive failures in the same periodic pass.
                    continue;
                }
                ToolSnapshotRefreshOutcome::Skipped | ToolSnapshotRefreshOutcome::Refreshed => {}
            }
            let Some(conn_def) = conn_def_opt else {
                continue;
            };
            let Some(transport) = build_transport_for_connection_with_supervisor(
                &self.connector_supervisor,
                &repo,
                conn,
                Some(&conn_def),
                &secrets,
                DEFAULT_HTTP_MCP_TIMEOUT,
                self.enterprise_id.is_none(),
            )
            .await
            else {
                continue;
            };

            if let Some(ref ev_def) = conn_def.events {
                // Dedicated concurrent long-poll connections are driven by `spawn_long_poll_supervisor`
                // when active so a 20s wait never stalls periodic passes or double-polls.
                if ev_def.long_poll
                    && self
                        .long_poll_supervisor_active
                        .load(std::sync::atomic::Ordering::Acquire)
                {
                    continue;
                }
                let min_interval_secs = i64::from(ev_def.interval_seconds.unwrap_or(0));
                let should_poll = if self.enforce_event_poll_interval && min_interval_secs > 0 {
                    let last = self
                        .last_event_poll_at
                        .lock()
                        .expect("last_event_poll_at")
                        .get(&conn.id)
                        .copied();
                    last.is_none_or(|prev| {
                        now.signed_duration_since(prev).num_seconds() >= min_interval_secs
                    })
                } else {
                    true
                };
                if should_poll {
                    let source_str = match ev_def.source {
                        PluginEventSourceKind::Email => "email",
                        PluginEventSourceKind::Plugin => "plugin",
                    };
                    match self
                        .event_poller
                        .poll_connection_once(
                            conn.id,
                            &conn.plugin_key,
                            &conn.account_label,
                            source_str,
                            &ev_def.poll_tool,
                            transport.as_ref(),
                            now,
                        )
                        .await
                    {
                        Ok(outcome) => {
                            self.clear_connection_runtime_failure(conn.id);
                            self.last_event_poll_at
                                .lock()
                                .expect("last_event_poll_at")
                                .insert(conn.id, now);
                            report.event_connections_polled += 1;
                            if let crate::plugins::PollEventsOutcome::Dispatched {
                                routines_triggered,
                                ..
                            } = outcome
                            {
                                report.event_routines_triggered += routines_triggered;
                            }
                        }
                        Err(err) => {
                            self.last_event_poll_at
                                .lock()
                                .expect("last_event_poll_at")
                                .insert(conn.id, now);
                            let safe_err = redact_with_connection_secrets(err.message(), &secrets);
                            warn!(connection_id = %conn.id, plugin_key = %conn.plugin_key, code = %err.code(), error = %safe_err, "Plugin event poll failed");
                            if self
                                .record_connection_runtime_failure(
                                    conn,
                                    &secrets,
                                    err.code(),
                                    err.message(),
                                    matches!(err, CoreError::Unauthorized { .. }),
                                )
                                .await
                            {
                                degraded_in_pass.insert(conn.id);
                            }
                        }
                    }
                }
            }

            if !degraded_in_pass.contains(&conn.id)
                && let Some(ref wt_def) = conn_def.work_tracking
            {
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

                // When `dsh-web` declares a workspace scope tool (`workspace_list`), discover
                // non-hidden managed workspaces first so hidden / excluded workspaces are skipped
                // and workspace display names are attached to synced sessions.
                let mut allowed_scopes: Option<std::collections::HashMap<String, String>> = None;
                let mut scope_failed = false;
                if conn.plugin_key == "dsh-web" && !wt_def.scope_tool.trim().is_empty() {
                    match transport.call_tool(&wt_def.scope_tool, json!({})).await {
                        Ok(scope_res) if !scope_res.is_error => {
                            let parsed_scope = parse_mcp_call_json_content(&scope_res);
                            if let Some(arr) = parsed_scope
                                .get("workspaces")
                                .or_else(|| parsed_scope.get("items"))
                                .and_then(Value::as_array)
                            {
                                let mut map = std::collections::HashMap::new();
                                for ws in arr {
                                    let hidden =
                                        ws.get("hidden").and_then(Value::as_bool).unwrap_or(false);
                                    if hidden {
                                        continue;
                                    }
                                    if let Some(wid) = ws
                                        .get("workspaceId")
                                        .or_else(|| ws.get("id"))
                                        .and_then(Value::as_str)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                    {
                                        if excluded_scopes.contains(wid) {
                                            continue;
                                        }
                                        let wname = ws
                                            .get("name")
                                            .and_then(Value::as_str)
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or(wid);
                                        map.insert(wid.to_owned(), wname.to_owned());
                                    }
                                }
                                allowed_scopes = Some(map);
                            } else {
                                scope_failed = true;
                            }
                        }
                        Ok(_) => {
                            scope_failed = true;
                        }
                        Err(err) => {
                            warn!(connection_id = %conn.id, error = ?err, "Plugin work scope_tool call failed");
                            scope_failed = true;
                        }
                    }
                }

                let mut sessions: Vec<botseat_plugins::work_tracking::RawExternalWorkSession> =
                    Vec::new();
                let mut seen_ids = std::collections::HashSet::new();
                let max_pages = if conn.plugin_key == "dsh-web" { 5 } else { 1 };
                const PAGE_SIZE: usize = 50;
                let mut list_failed = scope_failed;
                for page in 0..max_pages {
                    if list_failed {
                        break;
                    }
                    let list_args = if conn.plugin_key == "dsh-web" {
                        json!({ "limit": PAGE_SIZE, "offset": page * PAGE_SIZE })
                    } else {
                        json!({})
                    };
                    match transport.call_tool(&wt_def.list_tool, list_args).await {
                        Ok(res) if !res.is_error => {
                            let parsed = parse_mcp_call_json_content(&res);
                            for mut s in parse_work_sessions_response(&parsed) {
                                if !seen_ids.insert(s.external_id.clone()) {
                                    continue;
                                }
                                if let Some(ref sid) = s.scope_id {
                                    if excluded_scopes.contains(sid) {
                                        continue;
                                    }
                                    if let Some(ref scopes) = allowed_scopes {
                                        let Some(wname) = scopes.get(sid) else {
                                            continue;
                                        };
                                        if let Some(obj) = s.extra.as_object_mut()
                                            && !obj.contains_key("workspaceName")
                                        {
                                            obj.insert("workspaceName".to_owned(), json!(wname));
                                        }
                                    }
                                } else if allowed_scopes.is_some() {
                                    continue;
                                }
                                sessions.push(s);
                            }
                            if parsed.get("hasMore").and_then(Value::as_bool) != Some(true) {
                                break;
                            }
                        }
                        Ok(_) => break,
                        Err(err) => {
                            warn!(connection_id = %conn.id, error = ?err, "Plugin work list_tool call failed");
                            list_failed = true;
                            break;
                        }
                    }
                }
                if !list_failed && !sessions.is_empty() {
                    let created_by = wt_def.created_by_tool.as_deref();
                    if let Err(err) = self
                        .work_syncer
                        .sync_sessions(conn.id, &conn.plugin_key, created_by, false, 300, sessions)
                        .await
                    {
                        warn!(connection_id = %conn.id, error = %err, "Plugin work sync failed");
                    } else {
                        report.work_connections_synced += 1;
                    }
                }
            }
        }

        // 5. External inbound messaging poll across enabled `external_messaging_bindings`
        //    Poll concurrently so long-polling bindings (e.g. WeChat iLink) never serialize or
        //    stall other connectors.
        let bindings = repo
            .list_enabled_messaging_bindings()
            .await
            .map_err(|e| e.to_core_error())?;
        let poll_futs = bindings.into_iter().filter_map(|binding| {
            let conn = connections
                .iter()
                .find(|c| c.id == binding.connection_id)?
                .clone();
            if conn.status != PluginConnectionStatus::Ready || degraded_in_pass.contains(&conn.id) {
                return None;
            }
            Some(async move {
                let repo = Spec010PluginRepo::new(self.pool.clone());
                let secrets = load_connection_secrets(&self.pool, &self.auth_secret, &conn).await;
                let conn_def_in = load_connector_def(&repo, &conn.plugin_key).await;
                let Some(transport) = build_transport_for_connection_with_supervisor(
                    &self.connector_supervisor,
                    &repo,
                    &conn,
                    conn_def_in.as_ref(),
                    &secrets,
                    DEFAULT_HTTP_MCP_TIMEOUT,
                    self.enterprise_id.is_none(),
                )
                .await
                else {
                    return 0usize;
                };
                let poll_tool = conn_def_in
                    .and_then(|d| d.messaging)
                    .map(|m| m.inbound.poll_tool)
                    .unwrap_or_else(|| "poll_messages".to_owned());

                match transport
                    .call_tool(&poll_tool, json!({ "cursor": binding.inbound_cursor }))
                    .await
                {
                    Ok(res) if !res.is_error => {
                        self.clear_connection_runtime_failure(conn.id);
                        let parsed = parse_mcp_call_json_content(&res);

                        // Persist WeChat iLink per-peer `context_token` entries under internal
                        // `config["_wechatContextTokens"]` (hidden from `GET /configuration`,
                        // oldest-first LRU capped to 200 peers, conditional atomic SQL update).
                        if conn.plugin_key == "wechat"
                            && let Some(new_tokens) =
                                parsed.get("contextTokens").and_then(Value::as_object)
                            && !new_tokens.is_empty()
                            && let Ok(Some(current_conn)) = repo.get_connection(conn.id).await
                            && current_conn.status == PluginConnectionStatus::Ready
                        {
                            let mut ct_map = current_conn
                                .config
                                .get("_wechatContextTokens")
                                .and_then(Value::as_object)
                                .cloned()
                                .unwrap_or_default();
                            let now_iso = now.to_rfc3339();
                            let mut changed = false;
                            for (peer, tok) in new_tokens {
                                if let Some(ts) = tok.as_str().filter(|s| !s.is_empty()) {
                                    let existing_tok = ct_map
                                        .get(peer)
                                        .and_then(|e| e.get("token").and_then(Value::as_str).or_else(|| e.as_str()));
                                    if existing_tok != Some(ts) {
                                        ct_map.insert(
                                            peer.clone(),
                                            json!({ "token": ts, "updatedAt": now_iso }),
                                        );
                                        changed = true;
                                    }
                                }
                            }
                            while ct_map.len() > 200 {
                                let oldest_key = ct_map
                                    .iter()
                                    .min_by_key(|(_, v)| {
                                        v.get("updatedAt")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_owned()
                                    })
                                    .map(|(k, _)| k.clone());
                                if let Some(k) = oldest_key {
                                    ct_map.remove(&k);
                                } else {
                                    break;
                                }
                            }
                            if changed {
                                let _ = sqlx::query(
                                    "UPDATE plugin_connections SET config = jsonb_set(COALESCE(config, '{}'::jsonb), '{_wechatContextTokens}', $2::jsonb, true), updated_at = now() WHERE id = $1 AND status = 'ready'",
                                )
                                .bind(conn.id)
                                .bind(Value::Object(ct_map))
                                .execute(&self.pool)
                                .await;
                            }
                        }

                        let batch_next_cursor = parsed
                            .get("nextCursor")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        let raw_val = parsed
                            .get("messages")
                            .or_else(|| parsed.get("envelopes"))
                            .cloned()
                            .unwrap_or(parsed);
                        if let Ok(envelopes) =
                            serde_json::from_value::<Vec<ExternalMessageEnvelope>>(raw_val)
                        {
                            if let Err(err) = self
                                .inbound_poller
                                .process_polled_batch_with_cursor(
                                    binding.connection_id,
                                    envelopes,
                                    batch_next_cursor.as_deref(),
                                    now,
                                )
                                .await
                            {
                                warn!(connection_id = %binding.connection_id, error = %err, "External inbound batch processing failed");
                            } else {
                                return 1usize;
                            }
                        }
                        0usize
                    }
                    Ok(res) => {
                        let err_text =
                            extract_mcp_error_text(&res, "External inbound poll returned an error");
                        let safe_err = redact_with_connection_secrets(&err_text, &secrets);
                        warn!(connection_id = %binding.connection_id, error = %safe_err, "External inbound poll_tool returned error result");
                        self.record_connection_runtime_failure(
                            &conn,
                            &secrets,
                            "plugin_tool_error",
                            &err_text,
                            false,
                        )
                        .await;
                        0usize
                    }
                    Err(err) => {
                        let core_err = err.to_core_error();
                        let safe_err = redact_with_connection_secrets(core_err.message(), &secrets);
                        warn!(connection_id = %binding.connection_id, code = %core_err.code(), error = %safe_err, "External inbound poll_tool call failed");
                        self.record_connection_runtime_failure(
                            &conn,
                            &secrets,
                            core_err.code(),
                            core_err.message(),
                            matches!(core_err, CoreError::Unauthorized { .. }),
                        )
                        .await;
                        0usize
                    }
                }
            })
        });
        for polled in futures_util::future::join_all(poll_futs).await {
            report.inbound_bindings_polled += polled;
        }

        Ok(report)
    }
}

// =============================================================================
// Agent Loop Plugin Tool Bridge (`filter_bot_visible_tools` + `LazyToolCatalog` + `ToolPermissionGate`)
// =============================================================================

/// Bridge injecting Spec 010 Bot-visible plugin tools into `NativeAgentLoop`.
/// Dynamic Tier 3 plugin/MCP namespace exposed to `FindTools` + `CallTool` without ever
/// mutating the top-level `tools` array (`Spec 004.2` Req 6).
#[derive(Debug, Clone)]
pub struct PluginDynamicNamespace {
    pub name: String,
    pub status: String,
    pub status_message: Option<String>,
    pub description: String,
    pub instructions: Option<String>,
    pub tools: Vec<ToolDescriptor>,
}

#[async_trait]
pub trait PluginToolBridge: Send + Sync {
    async fn visible_plugin_tools(
        &self,
        task_context: &str,
    ) -> Result<Vec<ToolDescriptor>, CoreError>;

    /// Return Tier 3 dynamic plugin/MCP namespaces (including non-ready connection statuses)
    /// so `NativeAgentLoop` registers them into `DynamicToolCatalog` instead of mutating
    /// top-level `tools`. Defaults to grouping `visible_plugin_tools` by namespace.
    async fn dynamic_plugin_namespaces(
        &self,
        task_context: &str,
    ) -> Result<Vec<PluginDynamicNamespace>, CoreError> {
        let tools = self.visible_plugin_tools(task_context).await?;
        let mut grouped: BTreeMap<String, Vec<ToolDescriptor>> = BTreeMap::new();
        for t in tools {
            let ns = t
                .namespace
                .strip_prefix("plugin:")
                .unwrap_or(&t.namespace)
                .to_owned();
            grouped.entry(ns).or_default().push(t);
        }
        Ok(grouped
            .into_iter()
            .map(|(name, tools)| PluginDynamicNamespace {
                description: format!("Connected plugin namespace '{name}'"),
                name,
                status: "ready".to_owned(),
                status_message: None,
                instructions: None,
                tools,
            })
            .collect())
    }

    /// Returns `(can_upload, can_download)` indicating whether this bot currently has at least
    /// one authorized `ready` storage connection supporting upload / download (`Spec 004.3`).
    async fn file_transfer_capabilities(&self) -> Result<(bool, bool), CoreError> {
        Ok((false, false))
    }

    async fn execute_plugin_tool(
        &self,
        call_id: &str,
        tool_name: &str,
        args: &Value,
        cfg: &AgentTurnConfig,
    ) -> Result<Option<String>, CoreError>;
}

fn canonical_json_string(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (idx, k) in keys.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                out.push_str(&canonical_json_string(&map[k]));
            }
            out.push('}');
            out
        }
        Value::Array(items) => {
            let mut out = String::from("[");
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json_string(item));
            }
            out.push(']');
            out
        }
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

async fn resolve_or_create_owner_bot_dm(pool: &PgPool, bot_id: Uuid) -> Result<Uuid, CoreError> {
    let direct_key = format!("bot_dm:{bot_id}");
    if let Some(existing) =
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM channels WHERE direct_key = $1")
            .bind(&direct_key)
            .fetch_optional(pool)
            .await
            .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?
    {
        return Ok(existing);
    }

    let cid = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO channels (id, kind, name, direct_key, metadata, created_at, updated_at)
        VALUES ($1, 'bot_dm', 'Bot DM', $2, '{}'::jsonb, now(), now())
        "#,
    )
    .bind(cid)
    .bind(&direct_key)
    .execute(pool)
    .await
    .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
    Ok(cid)
}

/// PG17-backed `PluginToolBridge` strictly enforcing:
/// 1. Owner-scoped `plugin_connections`
/// 2. `filter_bot_visible_tools` (host-only tools NEVER exposed)
/// 3. Spec 017 default-deny per-(connection, bot) storage access filtering & `storage_*` synthesis
/// 4. `LazyToolCatalog` folding (`catalog_search` / `catalog_load` / `catalog_execute`)
/// 5. `ToolPermissionGate` (Read=`Allow`, Write=`Ask`, Enterprise policy hook)
pub struct DbPluginToolBridge {
    pool: PgPool,
    auth_secret: Vec<u8>,
    owner_user_id: String,
    space_type: SpaceType,
    enterprise_id: Option<String>,
    bot_id: Option<Uuid>,
    research_readonly: bool,
    exclude_credential_plugins: bool,
    internal_server_url: Option<String>,
    control_token: Option<String>,
    policy_hook: Arc<dyn EnterprisePluginPolicyHook>,
    connector_supervisor: Arc<PersistentConnectorSupervisor>,
    wakeup: Option<crate::runtime::WakeupCallback>,
}

fn is_credential_plugin_key(plugin_key: &str) -> bool {
    matches!(plugin_key, "bitwarden" | "1password")
}

impl DbPluginToolBridge {
    pub fn new(
        pool: PgPool,
        auth_secret: Vec<u8>,
        owner_user_id: impl Into<String>,
        space_type: SpaceType,
        enterprise_id: Option<String>,
    ) -> Self {
        Self {
            pool,
            auth_secret,
            owner_user_id: owner_user_id.into(),
            space_type,
            enterprise_id,
            bot_id: None,
            research_readonly: false,
            exclude_credential_plugins: false,
            internal_server_url: None,
            control_token: None,
            policy_hook: Arc::new(DefaultEnterprisePluginPolicyHook::new()),
            connector_supervisor: PersistentConnectorSupervisor::global(),
            wakeup: None,
        }
    }

    pub fn with_wakeup(mut self, wakeup: Option<crate::runtime::WakeupCallback>) -> Self {
        self.wakeup = wakeup;
        self
    }

    pub fn with_connector_supervisor(
        mut self,
        supervisor: Arc<PersistentConnectorSupervisor>,
    ) -> Self {
        self.connector_supervisor = supervisor;
        self
    }

    /// Bind the authoritative bot identity executing this turn (required for Spec 017 storage tools).
    pub fn with_bot_id(mut self, bot_id: Option<Uuid>) -> Self {
        self.bot_id = bot_id;
        self
    }

    /// Mark whether this turn executes inside a `research_readonly` subagent context.
    pub fn with_research_readonly(mut self, readonly: bool) -> Self {
        self.research_readonly = readonly;
        self
    }

    /// Hide and block saved credential provider plugins (`bitwarden`, `1password`) in contexts
    /// where interactive credential access is forbidden (non-`computerUse` subagents & routines).
    pub fn with_exclude_credential_plugins(mut self, exclude: bool) -> Self {
        self.exclude_credential_plugins = exclude;
        self
    }

    /// Configure the Server internal API base URL & control token so storage executions route through
    /// `StorageExecutionService` without creating a `botseat-worker -> botseat-server` crate dependency.
    pub fn with_internal_server(
        mut self,
        internal_server_url: Option<String>,
        control_token: Option<String>,
    ) -> Self {
        self.internal_server_url = internal_server_url;
        self.control_token = control_token;
        self
    }

    /// Override the enterprise plugin policy hook (e.g. `HubEnterprisePluginPolicyHook`
    /// sharing `EnterprisePluginPolicyService` with the HTTP server).
    pub fn with_policy_hook(mut self, hook: Arc<dyn EnterprisePluginPolicyHook>) -> Self {
        self.policy_hook = hook;
        self
    }

    async fn resolve_storage_def(
        repo: &Spec010PluginRepo,
        plugin_key: &str,
    ) -> Option<ConnectorStorageDef> {
        if let Ok(Some(inst)) = repo.get_installation(plugin_key).await
            && let Ok(manifest) = serde_json::from_value::<PluginManifest>(inst.manifest)
            && let Some(st) = manifest.connections.into_iter().find_map(|c| c.storage)
        {
            return Some(st);
        }
        find_builtin_manifest(plugin_key)
            .and_then(|m| m.connections.into_iter().find_map(|c| c.storage))
    }

    fn effective_conn_owner(&self, conn: &PluginConnection) -> Option<String> {
        match conn
            .config
            .get("ownerUserId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(owner) => Some(owner.to_owned()),
            None if self.space_type == SpaceType::Personal => Some(self.owner_user_id.clone()),
            None => None,
        }
    }

    async fn load_catalog_and_gate(
        &self,
    ) -> Result<(LazyToolCatalog, ToolPermissionGate), CoreError> {
        let setting = IdentityRepo::new(self.pool.clone())
            .get_setting(SettingsNamespace::ToolCatalog)
            .await
            .map_err(|e| e.to_core_error())?;

        let owner_obj = setting
            .as_ref()
            .and_then(|s| s.value.get("owners"))
            .and_then(|o| o.get(&self.owner_user_id))
            .and_then(Value::as_object);

        let lazy_cfg = owner_obj
            .and_then(|o| o.get("lazyCatalog"))
            .and_then(|v| serde_json::from_value::<LazyCatalogConfig>(v.clone()).ok())
            .unwrap_or_default();

        let mut gate = ToolPermissionGate::new();
        if let Some(perms) = owner_obj
            .and_then(|o| o.get("permissions"))
            .and_then(Value::as_object)
        {
            for (tool_id, mode_val) in perms {
                if let Ok(mode) = serde_json::from_value::<ToolPermissionMode>(mode_val.clone()) {
                    gate.set_mode(tool_id.clone(), mode);
                }
            }
        }

        let mut catalog = LazyToolCatalog::new(lazy_cfg);
        let repo = Spec010PluginRepo::new(self.pool.clone());
        let conns = repo
            .list_connections(None)
            .await
            .map_err(|e| e.to_core_error())?;

        let ready_owner_conns: Vec<PluginConnection> = conns
            .into_iter()
            .filter(|conn| {
                conn.status == PluginConnectionStatus::Ready
                    && !(self.exclude_credential_plugins
                        && is_credential_plugin_key(&conn.plugin_key))
                    && conn
                        .config
                        .get("ownerUserId")
                        .and_then(Value::as_str)
                        .is_none_or(|o| o.is_empty() || o == self.owner_user_id)
                    && self
                        .policy_hook
                        .authorize(&PluginPolicyRequest::new(
                            self.space_type,
                            self.enterprise_id.clone(),
                            self.owner_user_id.clone(),
                            Some(conn.plugin_key.clone()),
                            PluginPolicyAction::InvokeTool,
                        ))
                        .is_ok()
            })
            .collect();

        // Load per-bot storage grants once when an authoritative bot_id is bound.
        let grants_by_conn: HashMap<Uuid, StorageBotGrant> = if let Some(bid) = self.bot_id {
            repo.list_storage_bot_grants_for_bot(bid)
                .await
                .map_err(|e| e.to_core_error())?
                .into_iter()
                .filter(|g| !g.is_empty() && g.owner_user_id == self.owner_user_id)
                .map(|g| (g.connection_id, g))
                .collect()
        } else {
            HashMap::new()
        };

        // Partition into non-storage vs authorized storage connections so multi-account
        // disambiguation uses ONLY the authorized connection set for storage plugins (I11).
        let mut non_storage_conns: Vec<PluginConnection> = Vec::new();
        let mut authorized_storage_conns: Vec<(
            PluginConnection,
            ConnectorStorageDef,
            StorageBotGrant,
        )> = Vec::new();

        for conn in ready_owner_conns {
            if let Some(st_def) = Self::resolve_storage_def(&repo, &conn.plugin_key).await {
                let conn_owner = self.effective_conn_owner(&conn);
                if let Some(grant) = grants_by_conn.get(&conn.id)
                    && conn_owner.as_deref() == Some(grant.owner_user_id.as_str())
                {
                    authorized_storage_conns.push((conn, st_def, grant.clone()));
                }
                // Unauthorized storage connections are strictly hidden (default deny)
            } else {
                non_storage_conns.push(conn);
            }
        }

        // Count ready connections per `plugin_key` for non-storage plugins
        let mut counts_by_plugin: BTreeMap<String, usize> = BTreeMap::new();
        for conn in &non_storage_conns {
            *counts_by_plugin.entry(conn.plugin_key.clone()).or_insert(0) += 1;
        }
        for conn in non_storage_conns {
            let conn_def = load_connector_def(&repo, &conn.plugin_key).await;
            let mut raw_tools = resolve_connection_raw_tools(&conn);
            if conn.plugin_key == botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY {
                let read_only = conn
                    .config
                    .get("values")
                    .and_then(|v| v.get("SLACK_READ_ONLY"))
                    .and_then(|v| v.as_bool().or_else(|| v.as_str().map(|s| s == "true")))
                    .unwrap_or(false);
                if read_only {
                    raw_tools.retain(|t| {
                        !botseat_plugins::connectors::slack::SLACK_WRITE_TOOLS
                            .contains(&t.name.as_str())
                    });
                }
            }
            if conn.plugin_key == "whatsapp" {
                let read_only = conn
                    .config
                    .get("values")
                    .and_then(|v| v.get("WHATSAPP_READ_ONLY"))
                    .and_then(|v| v.as_bool().or_else(|| v.as_str().map(|s| s == "true")))
                    .unwrap_or(false);
                if read_only {
                    raw_tools.retain(|t| {
                        !matches!(
                            t.name.as_str(),
                            "send_text"
                                | "send_file"
                                | "react_to_message"
                                | "edit_message"
                                | "update_chat"
                                | "backfill_history"
                        )
                    });
                }
            }
            // ALWAYS pass through `filter_bot_visible_tools` so host-only tools can NEVER leak
            let safe_tools = filter_bot_visible_tools(conn_def.as_ref(), &raw_tools);
            let multi_account = counts_by_plugin.get(&conn.plugin_key).copied().unwrap_or(0) > 1;
            for mut tool in safe_tools {
                let tool_id = if multi_account {
                    format!("{}@{}:{}", conn.plugin_key, conn.id, tool.name)
                } else {
                    format!("{}:{}", conn.plugin_key, tool.name)
                };
                if multi_account {
                    let base_desc = tool
                        .description
                        .clone()
                        .unwrap_or_else(|| format!("Plugin tool {}", tool.name));
                    tool.description = Some(format!("[{}] {base_desc}", conn.account_label));
                }
                catalog.register_tool(CatalogToolEntry {
                    tool_id,
                    group: conn.plugin_key.clone(),
                    connection_id: conn.id.to_string(),
                    plugin_key: conn.plugin_key.clone(),
                    descriptor: tool,
                });
            }
        }

        // Synthesize standardized `storage_*` tools ONLY for authorized storage connections
        let mut auth_storage_counts: BTreeMap<String, usize> = BTreeMap::new();
        for (conn, _, _) in &authorized_storage_conns {
            *auth_storage_counts
                .entry(conn.plugin_key.clone())
                .or_insert(0) += 1;
        }
        for (conn, st_def, grant) in authorized_storage_conns {
            let caps = st_def.effective_capabilities();
            let multi_account = auth_storage_counts
                .get(&conn.plugin_key)
                .copied()
                .unwrap_or(0)
                > 1;
            let synth_tools = synthesize_storage_bot_tools(
                &conn.account_label,
                &grant,
                &caps,
                self.research_readonly,
            );
            for tool in synth_tools {
                let tool_id = if multi_account {
                    format!("{}@{}:{}", conn.plugin_key, conn.id, tool.name)
                } else {
                    format!("{}:{}", conn.plugin_key, tool.name)
                };
                catalog.register_tool(CatalogToolEntry {
                    tool_id,
                    group: conn.plugin_key.clone(),
                    connection_id: conn.id.to_string(),
                    plugin_key: conn.plugin_key.clone(),
                    descriptor: tool,
                });
            }
        }

        Ok((catalog, gate))
    }

    async fn execute_resolved_tool(
        &self,
        call_id: &str,
        plugin_target: &str,
        tool_name: &str,
        args: &Value,
        cfg: &AgentTurnConfig,
    ) -> Result<String, CoreError> {
        let repo = Spec010PluginRepo::new(self.pool.clone());

        // Parse optional `<plugin_key>@<connection_id>` qualification or `_connectionId` argument (`R-4`)
        let (plugin_key, qualified_conn_id) = match plugin_target.split_once('@') {
            Some((pk, raw_id)) => {
                let parsed = Uuid::parse_str(raw_id).map_err(|_| {
                    CoreError::validation(
                        "invalid_connection_id",
                        format!(
                            "Invalid connection ID '{raw_id}' in tool target '{plugin_target}'"
                        ),
                    )
                })?;
                (pk, Some(parsed))
            }
            None => (plugin_target, None),
        };
        if self.exclude_credential_plugins && is_credential_plugin_key(plugin_key) {
            return Err(CoreError::forbidden(
                "credential_tool_forbidden",
                format!(
                    "Credential provider plugin '{plugin_key}' is forbidden in this execution context"
                ),
            ));
        }
        let arg_conn_id = args
            .get("_connectionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                Uuid::parse_str(s).map_err(|_| {
                    CoreError::validation(
                        "invalid_connection_id",
                        format!("Invalid '_connectionId' value '{s}'"),
                    )
                })
            })
            .transpose()?;
        let explicit_conn_id = qualified_conn_id.or(arg_conn_id);

        let mut forwarded_args = args.clone();
        if let Some(obj) = forwarded_args.as_object_mut() {
            obj.remove("_connectionId");
        }

        // Spec 017: Storage plugins & legacy `webdav_*` tools use the authorized-only connection set
        // and forward to `botseat-server` `StorageExecute` (zero worker->server crate dependency).
        let is_storage_plugin = Self::resolve_storage_def(&repo, plugin_key).await.is_some();
        if is_storage_plugin || is_storage_tool_name(tool_name) {
            return self
                .execute_storage_tool_for_bot(
                    &repo,
                    call_id,
                    plugin_key,
                    explicit_conn_id,
                    tool_name,
                    &forwarded_args,
                    cfg,
                )
                .await;
        }

        let conns: Vec<PluginConnection> = repo
            .list_connections(Some(plugin_key))
            .await
            .map_err(|e| e.to_core_error())?
            .into_iter()
            .filter(|c| {
                c.status == PluginConnectionStatus::Ready
                    && c.config
                        .get("ownerUserId")
                        .and_then(Value::as_str)
                        .is_none_or(|o| o.is_empty() || o == self.owner_user_id)
            })
            .collect();

        let conn = if let Some(target_id) = explicit_conn_id {
            conns
                .into_iter()
                .find(|c| c.id == target_id)
                .ok_or_else(|| {
                    CoreError::not_found(
                        "plugin_connection_unavailable",
                        format!(
                            "No ready connection '{target_id}' owned by user found for plugin '{plugin_key}'"
                        ),
                    )
                })?
        } else if conns.len() == 1 {
            conns.into_iter().next().unwrap()
        } else if conns.is_empty() {
            return Err(CoreError::not_found(
                "plugin_connection_unavailable",
                format!("No ready connection found for plugin '{plugin_key}'"),
            ));
        } else {
            let candidates: Vec<Value> = conns
                .iter()
                .map(|c| {
                    json!({
                        "connectionId": c.id,
                        "accountLabel": c.account_label,
                        "qualifiedToolId": format!("{}@{}:{}", c.plugin_key, c.id, tool_name),
                    })
                })
                .collect();
            return Err(CoreError::conflict(
                "ambiguous_plugin_connection",
                format!(
                    "Multiple ready connections exist for plugin '{plugin_key}'; specify '_connectionId' or use '<pluginKey>@<connectionId>:{tool_name}'"
                ),
            )
            .with_details(json!({
                "pluginKey": plugin_key,
                "candidates": candidates,
            })));
        };

        let conn_def = load_connector_def(&repo, &conn.plugin_key).await;
        let raw_tools = resolve_connection_raw_tools(&conn);
        let placeholder = DiscoveredMcpTool {
            name: tool_name.to_owned(),
            description: None,
            input_schema: json!({"type": "object"}),
            risk: None,
            annotations: None,
            meta: None,
        };
        let tool_ref = raw_tools
            .iter()
            .find(|t| t.name == tool_name)
            .unwrap_or(&placeholder);

        let (_, gate) = self.load_catalog_and_gate().await?;
        let tool_id = format!("{plugin_key}:{tool_name}");
        let ctx = if self.research_readonly {
            ToolInvocationContext::ResearchReadOnly
        } else {
            ToolInvocationContext::BotAgent
        };
        let decision = gate.evaluate(
            self.policy_hook.as_ref(),
            self.space_type,
            self.enterprise_id.clone(),
            &self.owner_user_id,
            &conn.plugin_key,
            conn_def.as_ref(),
            &raw_tools,
            &tool_id,
            tool_ref,
            ctx,
        )?;

        let bot_uuid = Uuid::parse_str(&cfg.bot_id).ok();

        match decision {
            ToolGateDecision::Allow => {}
            ToolGateDecision::RequireApproval {
                reason,
                tool_id: gated_tool_id,
                is_destructive,
            } => {
                // R-3: Persist real approval_requests + bot_dm card, or atomically consume if approved
                if let Err(err) = repo.expire_overdue_approvals().await {
                    warn!(error = %err, "Failed expiring overdue approvals in worker plugin bridge");
                }
                let args_hash = sha256_hex_bytes(canonical_json_string(&forwarded_args).as_bytes());
                let mut consumed = repo
                    .consume_plugin_tool_write_approval(
                        &self.owner_user_id,
                        call_id,
                        conn.id,
                        tool_name,
                        &args_hash,
                    )
                    .await
                    .map_err(|e| e.to_core_error())?;

                if consumed.is_none() {
                    if let Some(existing) = repo
                        .get_approval_by_source_call_id(call_id)
                        .await
                        .map_err(|e| e.to_core_error())?
                    {
                        if existing.owner_user_id != self.owner_user_id {
                            return Err(CoreError::forbidden(
                                "approval_owner_forbidden",
                                "Write approval for this callId belongs to another user",
                            ));
                        }
                        match existing.status {
                            ApprovalStatus::Consumed => {
                                return Err(CoreError::forbidden(
                                    "approval_already_consumed",
                                    "Write approval for this callId has already been consumed",
                                ));
                            }
                            ApprovalStatus::Denied => {
                                return Err(CoreError::forbidden(
                                    "approval_denied",
                                    "Write approval for this callId was denied by owner",
                                ));
                            }
                            ApprovalStatus::Expired => {
                                return Err(CoreError::forbidden(
                                    "approval_expired",
                                    "Write approval for this callId has expired",
                                ));
                            }
                            ApprovalStatus::Approved => {
                                return Err(CoreError::forbidden(
                                    "approval_payload_mismatch",
                                    "Approved callId does not match target connection, tool, or arguments",
                                ));
                            }
                            ApprovalStatus::Pending
                            | ApprovalStatus::ApprovalPending
                            | ApprovalStatus::VerificationPending => {
                                return Err(CoreError::forbidden(
                                    "plugin_tool_approval_required",
                                    format!(
                                        "Tool '{gated_tool_id}' requires owner approval before execution: {reason}"
                                    ),
                                )
                                .with_details(json!({
                                    "approvalId": existing.id,
                                    "channelId": existing.channel_id,
                                    "messageId": existing.message_id,
                                })));
                            }
                        }
                    }

                    // LLM retries in a new turn always receive a fresh provider-assigned `call_id`.
                    // Consume one unexpired approved single-use request for this `(owner, bot, conn, tool)`.
                    consumed = repo
                        .consume_approved_plugin_tool_write_for_bot(
                            &self.owner_user_id,
                            bot_uuid,
                            conn.id,
                            tool_name,
                            &args_hash,
                        )
                        .await
                        .map_err(|e| e.to_core_error())?;
                }

                if consumed.is_none() {
                    // Reuse an existing pending card for identical arguments so retries during
                    // multi-card approval flows never spam duplicate cards in chat.
                    if let Some(existing_pending) = repo
                        .find_pending_plugin_tool_write_approval(
                            &self.owner_user_id,
                            bot_uuid,
                            conn.id,
                            tool_name,
                            &args_hash,
                        )
                        .await
                        .map_err(|e| e.to_core_error())?
                    {
                        return Err(CoreError::forbidden(
                            "plugin_tool_approval_required",
                            format!(
                                "Tool '{gated_tool_id}' requires owner approval before execution: {reason}"
                            ),
                        )
                        .with_details(json!({
                            "approvalId": existing_pending.id,
                            "channelId": existing_pending.channel_id,
                            "messageId": existing_pending.message_id,
                        })));
                    }

                    // Spec 023 §2.3.2: Resolve the originating channel (preserving `bot_side_chat`)
                    // and any linked `bot_tasks` / `subagents` context from `cfg.run_id` BEFORE
                    // falling back to `bot_dm`, so temporary-session & background-task approvals
                    // stay bound to their true origin channel and task generation.
                    let mut origin_channel_id: Option<Uuid> = None;
                    let mut linked_subagent_id: Option<Uuid> = None;
                    let mut linked_task_id: Option<Uuid> = None;
                    let mut linked_generation: Option<i64> = None;
                    if let Ok(Some(run_ch)) = sqlx::query_scalar::<_, Option<Uuid>>(
                        "SELECT channel_id FROM runs WHERE id = $1",
                    )
                    .bind(cfg.run_id)
                    .fetch_optional(&self.pool)
                    .await
                    {
                        origin_channel_id = run_ch;
                    }
                    if let Ok(Some(sub_row)) = sqlx::query(
                        "SELECT id, parent_channel_id, task_id, task_generation FROM subagents WHERE current_run_id = $1 LIMIT 1",
                    )
                    .bind(cfg.run_id)
                    .fetch_optional(&self.pool)
                    .await
                    {
                        linked_subagent_id = sub_row.try_get("id").ok();
                        if origin_channel_id.is_none() {
                            origin_channel_id = sub_row
                                .try_get::<Option<Uuid>, _>("parent_channel_id")
                                .ok()
                                .flatten();
                        }
                        linked_task_id =
                            sub_row.try_get::<Option<Uuid>, _>("task_id").ok().flatten();
                        linked_generation = sub_row
                            .try_get::<Option<i64>, _>("task_generation")
                            .ok()
                            .flatten();
                    }

                    let mut req_payload = json!({
                        "approvalType": "plugin_tool_write",
                        "connectionId": conn.id.to_string(),
                        "pluginKey": conn.plugin_key,
                        "toolId": gated_tool_id,
                        "toolName": tool_name,
                        "argsHash": args_hash,
                        "isDestructive": is_destructive,
                        "arguments": forwarded_args,
                    });
                    if let Some(obj) = req_payload.as_object_mut() {
                        if let Some(cid) = origin_channel_id {
                            obj.insert("originChannelId".to_owned(), json!(cid));
                        }
                        obj.insert("runId".to_owned(), json!(cfg.run_id));
                        if let Some(sid) = linked_subagent_id {
                            obj.insert("subagentId".to_owned(), json!(sid));
                        }
                        if let Some(tid) = linked_task_id {
                            obj.insert("taskId".to_owned(), json!(tid));
                        }
                        if let Some(task_gen) = linked_generation {
                            obj.insert("generation".to_owned(), json!(task_gen));
                        }
                    }

                    let now = Utc::now();
                    let approval = ApprovalRequest {
                        id: new_uuid_v7(),
                        kind: ApprovalKind::HostAction,
                        owner_user_id: self.owner_user_id.clone(),
                        bot_id: bot_uuid,
                        run_id: Some(cfg.run_id),
                        channel_id: None,
                        message_id: None,
                        source_call_id: Some(call_id.to_owned()),
                        status: ApprovalStatus::ApprovalPending,
                        policy_version: Some(1),
                        read_lease_digest: None,
                        request_payload: req_payload,
                        decision_payload: None,
                        expires_at: Some(now + Duration::minutes(15)),
                        decided_at: None,
                        consumed_at: None,
                        created_at: now,
                        updated_at: now,
                    };
                    let (mut saved, _) = repo
                        .insert_or_get_approval(&approval)
                        .await
                        .map_err(|e| e.to_core_error())?;

                    if saved.channel_id.is_none()
                        && let Some(bid) = bot_uuid
                    {
                        let channel_id = match origin_channel_id {
                            Some(cid) => cid,
                            None => resolve_or_create_owner_bot_dm(&self.pool, bid).await?,
                        };
                        let msg_id = new_uuid_v7();
                        let card_meta = json!({
                            "cardType": "plugin-tool-write",
                            "ownerUserId": self.owner_user_id,
                            "approvalId": saved.id,
                            "connectionId": conn.id,
                            "pluginKey": conn.plugin_key,
                            "toolId": gated_tool_id,
                            "toolName": tool_name,
                            "isDestructive": is_destructive,
                            "originChannelId": channel_id,
                            "taskId": linked_task_id,
                            "subagentId": linked_subagent_id,
                            "generation": linked_generation,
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
                        .bind(bid)
                        .bind(format!(
                            "Approval required for plugin tool {}:{}",
                            conn.plugin_key, tool_name
                        ))
                        .bind(MessageStatus::Completed.as_str())
                        .bind(&card_meta)
                        .bind(now)
                        .execute(&self.pool)
                        .await
                        .map_err(|e| CoreError::unavailable("db_error", e.to_string()))?;
                        repo.link_approval_channel_message(saved.id, channel_id, msg_id)
                            .await
                            .map_err(|e| e.to_core_error())?;
                        saved.channel_id = Some(channel_id);
                        saved.message_id = Some(msg_id);
                    }

                    return Err(CoreError::forbidden(
                        "plugin_tool_approval_required",
                        format!(
                            "Tool '{gated_tool_id}' requires owner approval before execution: {reason}"
                        ),
                    )
                    .with_details(json!({
                        "approvalId": saved.id,
                        "channelId": saved.channel_id,
                        "messageId": saved.message_id,
                    })));
                }
            }
            ToolGateDecision::RequireExternalDraft { platform, .. } => {
                return Err(CoreError::conflict(
                    "external_draft_required",
                    format!("Tool '{tool_id}' must use DraftExternalMessage for '{platform}'"),
                ));
            }
        }

        // Enterprise stdio enforcement BEFORE `begin_invocation` so blocked calls never leave
        // a stuck `Running` row in `plugin_invocations`.
        let manifest = load_plugin_manifest(&repo, &conn.plugin_key).await;
        let has_config_override = has_enterprise_stdio_config_override(&conn.config);
        let enterprise_admitted_pkg = self.space_type == SpaceType::Enterprise
            && !has_config_override
            && is_enterprise_admitted_private_package(&repo, &conn.plugin_key).await;
        let persistent_spec = build_persistent_connector_spec(
            conn.id,
            &conn.plugin_key,
            &conn.config,
            conn_def.as_ref(),
        );
        let is_enterprise_allowed_persistent = enterprise_admitted_pkg
            || (!has_config_override
                && persistent_spec.as_ref().is_some_and(|s| {
                    is_enterprise_whitelisted_persistent_connector(&s.plugin_key, &s.command)
                }));
        let is_external_stdio = has_config_override
            || persistent_spec.is_some()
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
        if self.space_type == SpaceType::Enterprise
            && !is_enterprise_allowed_persistent
            && !enterprise_admitted_pkg
            && is_external_stdio
        {
            return Err(CoreError::forbidden(
                "enterprise_stdio_forbidden",
                "Enterprise space strictly forbids executing local stdio MCP subprocesses on the server",
            ));
        }

        // R-3: Record idempotent `63 plugin_invocations` row for Bot-path execution audit & attribution
        let now = Utc::now();
        let inv = PluginInvocation {
            id: new_uuid_v7(),
            call_id: call_id.to_owned(),
            connection_id: Some(conn.id),
            bot_id: bot_uuid,
            run_id: Some(cfg.run_id),
            tool_name: tool_name.to_owned(),
            status: PluginInvocationStatus::Running,
            duration_ms: None,
            error: None,
            created_at: now,
            completed_at: None,
        };
        let (existing_inv, created_new) = repo
            .begin_invocation(&inv)
            .await
            .map_err(|e| e.to_core_error())?;
        if !created_new {
            if existing_inv.tool_name != tool_name || existing_inv.connection_id != Some(conn.id) {
                return Err(CoreError::conflict(
                    "plugin_call_conflict",
                    format!("callId '{call_id}' was already used for a different plugin tool"),
                ));
            }
            return Ok(json!({
                "idempotentReplay": true,
                "invocationId": existing_inv.id,
                "status": existing_inv.status,
            })
            .to_string());
        }

        let started = Instant::now();
        let secrets = load_connection_secrets(&self.pool, &self.auth_secret, &conn).await;

        let exec_res: Result<String, CoreError> = async {
            if let Some(spec) = conn
                .config
                .get("openapiSpec")
                .and_then(|v| serde_json::from_value::<OpenApiParsedSpec>(v.clone()).ok())
            {
                let auth_cfg: OpenApiAuthConfig =
                    serde_json::from_value(secrets.clone()).unwrap_or(OpenApiAuthConfig::None);
                let allow_priv = conn
                    .config
                    .get("allowPrivateEndpoint")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let exec = OpenApiExecutor::new(spec, None, auth_cfg, allow_priv)?;
                let res = exec.execute(tool_name, &forwarded_args).await?;
                Ok(json!({ "status": res.status, "body": res.body }).to_string())
            } else if conn.config.get("managedProvider").and_then(Value::as_str) == Some("pipedream")
            {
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
                let safe_args = botseat_core::chat::degrade_recognized_mcp_tool_args(
                    tool_name,
                    &forwarded_args,
                );
                let res = pd
                    .call_app_tool(&self.owner_user_id, &app_slug, tool_name, safe_args)
                    .await?;
                Ok(res.content.to_string())
            } else if conn.config.get("managedProvider").and_then(Value::as_str) == Some("composio")
            {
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
                let safe_args = botseat_core::chat::degrade_recognized_mcp_tool_args(
                    tool_name,
                    &forwarded_args,
                );
                let res = comp
                    .execute_action(&self.owner_user_id, tool_name, safe_args)
                    .await?;
                Ok(res.content.to_string())
            } else if let Some(transport) = resolve_supervised_connector_transport(
                &self.connector_supervisor,
                &repo,
                &conn,
                conn_def.as_ref(),
                manifest.as_ref(),
                &secrets,
                self.space_type != SpaceType::Enterprise,
                if matches!(tool_name, "send_file" | "backfill_history") {
                    std::time::Duration::from_secs(130)
                } else {
                    std::time::Duration::from_secs(50)
                },
            )
            .await?
            {
                match transport
                    .call_tool(tool_name, forwarded_args.clone())
                    .await
                    .map_err(|e| e.to_core_error())
                {
                    Ok(res) if res.is_error => {
                        let parsed = parse_mcp_call_json_content(&res);
                        let err_text = extract_mcp_error_text(
                            &res,
                            "Persistent connector tool returned an error",
                        );
                        if conn.plugin_key == botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY
                            && (parsed.get("sessionExpired").and_then(Value::as_bool) == Some(true)
                                || botseat_plugins::connectors::slack::is_slack_session_expired_message(
                                    &err_text,
                                ))
                        {
                            let reason = parsed
                                .get("reason")
                                .or_else(|| parsed.get("errorCode"))
                                .and_then(Value::as_str)
                                .unwrap_or(&err_text);
                            mark_worker_slack_connection_expired(
                                &self.pool,
                                &self.connector_supervisor,
                                self.wakeup.as_ref(),
                                conn.id,
                                reason,
                            )
                            .await;
                            return Err(CoreError::unauthorized("slack_session_expired", err_text));
                        }
                        Err(CoreError::unavailable("plugin_tool_error", err_text))
                    }
                    Ok(res) => Ok(res.content.to_string()),
                    Err(err) => Err(err),
                }
            } else if let Some(client) = build_http_mcp_client_for_connection(
                &conn,
                conn_def.as_ref(),
                manifest.as_ref(),
                &secrets,
            )? {
                let safe_args = botseat_core::chat::degrade_recognized_mcp_tool_args(
                    tool_name,
                    &forwarded_args,
                );
                let res = match client.call_tool(tool_name, safe_args.clone()).await {
                    // HTTP 401 means the request never ran: refresh the OAuth token once and retry.
                    Err(err) if err.is_unauthorized() => {
                        match recover_rejected_oauth_token(
                            &self.pool,
                            &self.auth_secret,
                            &conn,
                            &secrets,
                        )
                        .await
                        {
                            OAuthRejectionRecovery::Refreshed(fresh) => {
                                match build_http_mcp_client_for_connection(
                                    &conn,
                                    conn_def.as_ref(),
                                    manifest.as_ref(),
                                    &fresh,
                                )? {
                                    Some(retry) => retry.call_tool(tool_name, safe_args).await,
                                    None => Err(err),
                                }
                            }
                            OAuthRejectionRecovery::Temporary(msg) => {
                                return Err(CoreError::unavailable(
                                    "plugin_token_refresh_failed",
                                    format!(
                                        "Authorization could not be refreshed. Try again shortly. ({msg})"
                                    ),
                                ));
                            }
                            OAuthRejectionRecovery::ReauthorizationRequired(refresh_reason) => {
                                Err(McpClientError::Unauthorized(format!(
                                    "{} ({refresh_reason})",
                                    err.to_core_error().message()
                                )))
                            }
                            OAuthRejectionRecovery::NotApplicable => Err(err),
                        }
                    }
                    other => other,
                }
                .map_err(|e| e.to_core_error())?;
                if res.is_error {
                    let err_text = extract_mcp_error_text(&res, "HTTP MCP tool returned an error");
                    Err(CoreError::unavailable("plugin_tool_error", err_text))
                } else {
                    Ok(res.content.to_string())
                }
            } else if let Some(client) = build_worker_stdio_client(
                &self.connector_supervisor,
                &repo,
                &conn,
                conn_def.as_ref(),
                &secrets,
                DEFAULT_HTTP_MCP_TIMEOUT,
            )
            .await?
            {
                let safe_args = botseat_core::chat::degrade_recognized_mcp_tool_args(
                    tool_name,
                    &forwarded_args,
                );
                let res = client
                    .call_tool(tool_name, safe_args)
                    .await
                    .map_err(|e| e.to_core_error())?;
                if res.is_error {
                    let err_text = extract_mcp_error_text(&res, "Stdio MCP tool returned an error");
                    Err(CoreError::unavailable("plugin_tool_error", err_text))
                } else {
                    Ok(res.content.to_string())
                }
            } else {
                let empty = json!({});
                let raw_values = conn.config.get("values").unwrap_or(&empty);
                let enriched_values = inject_db_peers_into_values(
                    &self.pool,
                    conn.id,
                    &conn.plugin_key,
                    tool_name,
                    raw_values,
                )
                .await?;
                let out = dispatch_builtin_connector_tool(
                    &conn.plugin_key,
                    tool_name,
                    &forwarded_args,
                    &enriched_values,
                    &secrets,
                )
                .await?;
                Ok(out.to_string())
            }
        }
        .await;

        let elapsed_ms = started.elapsed().as_millis().min(i32::MAX as u128) as i32;
        match exec_res {
            Ok(output) => {
                if let Err(err) = repo
                    .finish_invocation(call_id, PluginInvocationStatus::Completed, elapsed_ms, None)
                    .await
                {
                    warn!(call_id, error = %err, "Failed finalizing completed Bot plugin invocation");
                }
                Ok(output)
            }
            Err(err) => {
                if let Err(fin_err) = repo
                    .finish_invocation(
                        call_id,
                        PluginInvocationStatus::Failed,
                        elapsed_ms,
                        Some(err.code()),
                    )
                    .await
                {
                    warn!(call_id, error = %fin_err, "Failed finalizing failed Bot plugin invocation");
                }
                if let Some(RuntimeFailureDisposition::ImmediateNeedsAuth(reason)) =
                    classify_runtime_connection_failure(
                        &conn.plugin_key,
                        err.code(),
                        err.message(),
                        matches!(err, CoreError::Unauthorized { .. }),
                    )
                {
                    mark_connection_runtime_degraded(
                        &self.pool,
                        &self.connector_supervisor,
                        self.wakeup.as_ref(),
                        &conn,
                        &secrets,
                        PluginConnectionStatus::NeedsAuth,
                        &reason,
                    )
                    .await;
                }
                Err(err)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_storage_tool_for_bot(
        &self,
        repo: &Spec010PluginRepo,
        call_id: &str,
        plugin_key: &str,
        explicit_conn_id: Option<Uuid>,
        tool_name: &str,
        forwarded_args: &Value,
        cfg: &AgentTurnConfig,
    ) -> Result<String, CoreError> {
        let bot_id = self
            .bot_id
            .or_else(|| Uuid::parse_str(&cfg.bot_id).ok())
            .ok_or_else(|| {
                CoreError::forbidden(
                    "storage_access_denied",
                    "Storage tool invocation requires an authoritative botId",
                )
                .with_details(json!({"reasonCode": StorageDenyReason::MissingBotContext.as_str()}))
            })?;

        let grants_by_conn: HashMap<Uuid, StorageBotGrant> = repo
            .list_storage_bot_grants_for_bot(bot_id)
            .await
            .map_err(|e| e.to_core_error())?
            .into_iter()
            .filter(|g| !g.is_empty() && g.owner_user_id == self.owner_user_id)
            .map(|g| (g.connection_id, g))
            .collect();

        let ready_authorized: Vec<PluginConnection> = repo
            .list_connections(Some(plugin_key))
            .await
            .map_err(|e| e.to_core_error())?
            .into_iter()
            .filter(|c| {
                c.status == PluginConnectionStatus::Ready
                    && grants_by_conn.contains_key(&c.id)
                    && self.effective_conn_owner(c).as_deref() == Some(self.owner_user_id.as_str())
            })
            .collect();

        let conn = if let Some(target_id) = explicit_conn_id {
            ready_authorized
                .into_iter()
                .find(|c| c.id == target_id)
                .ok_or_else(|| {
                    CoreError::forbidden(
                        "storage_access_denied",
                        "Bot is not authorized to access the specified storage connection (default deny)",
                    )
                    .with_details(json!({"reasonCode": StorageDenyReason::BotNotGranted.as_str()}))
                })?
        } else if ready_authorized.len() == 1 {
            ready_authorized.into_iter().next().unwrap()
        } else if ready_authorized.is_empty() {
            return Err(CoreError::forbidden(
                "storage_access_denied",
                "Bot is not authorized to access this storage connection (default deny)",
            )
            .with_details(json!({"reasonCode": StorageDenyReason::BotNotGranted.as_str()})));
        } else {
            let candidates: Vec<Value> = ready_authorized
                .iter()
                .map(|c| {
                    json!({
                        "connectionId": c.id,
                        "accountLabel": c.account_label,
                        "qualifiedToolId": format!("{}@{}:{}", c.plugin_key, c.id, tool_name),
                    })
                })
                .collect();
            return Err(CoreError::conflict(
                "ambiguous_plugin_connection",
                format!(
                    "Multiple authorized storage connections exist for plugin '{plugin_key}'; specify '_connectionId' or use '<pluginKey>@<connectionId>:{tool_name}'"
                ),
            )
            .with_details(json!({
                "pluginKey": plugin_key,
                "candidates": candidates,
            })));
        };

        // Forward to Server's unified `StorageExecutionService` via `/api/internal/tools/call` when configured.
        if let Some(ref base_url) = self.internal_server_url
            && !base_url.trim().is_empty()
        {
            let client = crate::spec005::internal_tool_bridge::InternalToolsHttpClient::new(
                base_url.clone(),
                self.control_token.clone(),
            );
            let auth_run = botseat_db::RuntimeRepo::new(self.pool.clone())
                .get_authoritative_run_context(cfg.run_id)
                .await
                .ok()
                .flatten();
            let ctx = match auth_run {
                Some(run) => crate::spec005::internal_tool_bridge::InternalToolTurnContext {
                    bot_id,
                    is_primary_bot: false,
                    is_enterprise: self.space_type == SpaceType::Enterprise,
                    run_id: Some(cfg.run_id),
                    channel_id: run.channel_id,
                    channel_kind: None,
                    group_mode: None,
                    is_group_coordinator: false,
                    run_origin: run.origin,
                    is_subagent: run.is_subagent || self.research_readonly,
                    subagent_type: if self.research_readonly {
                        Some("research_readonly".to_owned())
                    } else {
                        run.subagent_type
                    },
                    is_silent_digest: false,
                    user_message_id: None,
                    project_id: None,
                },
                None => crate::spec005::internal_tool_bridge::InternalToolTurnContext {
                    bot_id,
                    is_primary_bot: false,
                    is_enterprise: self.space_type == SpaceType::Enterprise,
                    run_id: None,
                    channel_id: None,
                    channel_kind: None,
                    group_mode: None,
                    is_group_coordinator: false,
                    run_origin: if self.research_readonly {
                        "subagent".to_owned()
                    } else {
                        "channel".to_owned()
                    },
                    is_subagent: self.research_readonly,
                    subagent_type: if self.research_readonly {
                        Some("research_readonly".to_owned())
                    } else {
                        None
                    },
                    is_silent_digest: false,
                    user_message_id: None,
                    project_id: None,
                },
            };
            let out = client
                .call_tool(
                    &ctx,
                    "StorageExecute",
                    &json!({
                        "connectionId": conn.id,
                        "toolName": tool_name,
                        "callId": call_id,
                        "arguments": forwarded_args,
                    }),
                )
                .await?;
            return Ok(out.to_string());
        }

        // Local guard fallback (for isolated worker PG tests without an HTTP server mounted):
        // still enforces the exact same pure `evaluate_storage_bot_access` policy.
        let grant = grants_by_conn.get(&conn.id);
        let canonical = canonical_storage_tool_name(tool_name).ok_or_else(|| {
            CoreError::forbidden("storage_access_denied", "Unsupported storage tool")
                .with_details(json!({"reasonCode": StorageDenyReason::PermissionDenied.as_str()}))
        })?;
        let bot = Spec005BotRepo::new(self.pool.clone())
            .get_bot(bot_id)
            .await
            .map_err(|e| e.to_core_error())?
            .ok_or_else(|| CoreError::not_found("bot_not_found", "Bot not found"))?;
        let conn_owner = self.effective_conn_owner(&conn);
        let op = match canonical {
            STORAGE_TOOL_LIST => StorageOperation::List,
            STORAGE_TOOL_SEARCH => StorageOperation::Search,
            STORAGE_TOOL_READ => StorageOperation::Read,
            STORAGE_TOOL_WRITE => StorageOperation::Write {
                overwrite: forwarded_args
                    .get("overwrite")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            },
            STORAGE_TOOL_MKDIR => StorageOperation::Mkdir,
            STORAGE_TOOL_MOVE => StorageOperation::Move,
            STORAGE_TOOL_DELETE => StorageOperation::Delete,
            _ => StorageOperation::List,
        };
        let target = StorageTargetRef {
            root_id: forwarded_args
                .get("rootId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            item_id: forwarded_args
                .get("itemId")
                .or_else(|| forwarded_args.get("parentId"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            path: forwarded_args
                .get("path")
                .and_then(Value::as_str)
                .map(str::to_owned),
            ancestor_folder_ids: Vec::new(),
            read_only_root: false,
        };
        let caps = Self::resolve_storage_def(repo, &conn.plugin_key)
            .await
            .map(|d| d.effective_capabilities())
            .unwrap_or_default();
        match evaluate_storage_bot_access(
            grant,
            &StorageAccessRequest {
                connection_owner_user_id: conn_owner.as_deref(),
                bot_owner_user_id: &bot.owner_user_id,
                operation: op,
                target: &target,
                secondary_target: None,
                is_research_readonly: self.research_readonly,
                scoped_directory_grant_supported: caps.scoped_directory_grant,
            },
        ) {
            StorageAccessDecision::Deny {
                reason_code,
                message,
            } => Err(CoreError::forbidden("storage_access_denied", message)
                .with_details(json!({"reasonCode": reason_code.as_str()}))),
            StorageAccessDecision::RequireApproval => Err(CoreError::forbidden(
                "plugin_tool_approval_required",
                "Storage write/delete operation requires owner approval",
            )),
            StorageAccessDecision::Allow => Err(CoreError::unavailable(
                "storage_internal_server_unconfigured",
                "Worker storage execution requires internal_server_url to reach StorageExecutionService",
            )),
        }
    }
}

fn synthesize_storage_bot_tools(
    account_label: &str,
    grant: &StorageBotGrant,
    caps: &StorageCapabilities,
    research_readonly: bool,
) -> Vec<DiscoveredMcpTool> {
    let scope_note = if grant.allowed_scopes.is_empty() {
        String::new()
    } else {
        let labels: Vec<String> = grant
            .allowed_scopes
            .iter()
            .map(|s| {
                s.label
                    .clone()
                    .or_else(|| s.path.clone())
                    .unwrap_or_else(|| s.root_id.clone())
            })
            .collect();
        format!(" Allowed scopes: [{}].", labels.join(", "))
    };
    let mut tools = Vec::new();
    let make = |name: &str, desc: String, risk: ToolRisk, schema: Value| DiscoveredMcpTool {
        name: name.to_owned(),
        description: Some(format!("[{account_label}] {desc}{scope_note}")),
        input_schema: schema,
        risk: Some(risk),
        annotations: Some(McpToolAnnotations {
            read_only_hint: Some(risk == ToolRisk::Read),
            destructive_hint: Some(risk == ToolRisk::Destructive),
            ..Default::default()
        }),
        meta: None,
    };

    if grant.has(StoragePermission::List) {
        tools.push(make(
            STORAGE_TOOL_LIST,
            "List directory entries on this authorized storage connection.".to_owned(),
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "rootId": { "type": "string" },
                    "parentId": { "type": "string" },
                    "path": { "type": "string" },
                    "cursor": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200 }
                }
            }),
        ));
        if caps.search {
            tools.push(make(
                STORAGE_TOOL_SEARCH,
                "Search files and folders on this authorized storage connection.".to_owned(),
                ToolRisk::Read,
                json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "rootId": { "type": "string" },
                        "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                    },
                    "required": ["query"]
                }),
            ));
        }
    }

    if grant.has(StoragePermission::Read) {
        tools.push(make(
            STORAGE_TOOL_READ,
            "Read a file from this authorized storage connection (text inline or streamed to asset store).".to_owned(),
            ToolRisk::Read,
            json!({
                "type": "object",
                "properties": {
                    "rootId": { "type": "string" },
                    "itemId": { "type": "string" },
                    "path": { "type": "string" },
                    "exportMimeType": { "type": "string" },
                    "maxTextBytes": { "type": "integer", "minimum": 256, "maximum": 65536 }
                },
                "required": ["itemId"]
            }),
        ));
    }

    if !research_readonly && grant.has(StoragePermission::Write) && caps.writable {
        tools.push(make(
            STORAGE_TOOL_WRITE,
            "Write or upload a file to this authorized storage connection.".to_owned(),
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "rootId": { "type": "string" },
                    "parentId": { "type": "string" },
                    "fileName": { "type": "string" },
                    "content": { "type": "string" },
                    "assetSha256": { "type": "string" },
                    "mimeType": { "type": "string" },
                    "overwrite": { "type": "boolean" }
                },
                "required": ["parentId", "fileName"]
            }),
        ));
        tools.push(make(
            STORAGE_TOOL_MKDIR,
            "Create a directory on this authorized storage connection.".to_owned(),
            ToolRisk::Write,
            json!({
                "type": "object",
                "properties": {
                    "rootId": { "type": "string" },
                    "parentId": { "type": "string" },
                    "name": { "type": "string" }
                },
                "required": ["parentId", "name"]
            }),
        ));
    }

    if !research_readonly && grant.has(StoragePermission::Delete) && caps.supports_move {
        tools.push(make(
            STORAGE_TOOL_MOVE,
            "Move or rename a file or directory on this authorized storage connection.".to_owned(),
            ToolRisk::Destructive,
            json!({
                "type": "object",
                "properties": {
                    "rootId": { "type": "string" },
                    "itemId": { "type": "string" },
                    "targetRootId": { "type": "string" },
                    "targetParentId": { "type": "string" },
                    "newName": { "type": "string" }
                },
                "required": ["itemId", "targetParentId"]
            }),
        ));
    }

    if !research_readonly && grant.has(StoragePermission::Delete) && caps.supports_delete {
        tools.push(make(
            STORAGE_TOOL_DELETE,
            "Delete a file or directory on this authorized storage connection.".to_owned(),
            ToolRisk::Destructive,
            json!({
                "type": "object",
                "properties": {
                    "rootId": { "type": "string" },
                    "itemId": { "type": "string" },
                    "path": { "type": "string" }
                },
                "required": ["itemId"]
            }),
        ));
    }

    tools
}

#[async_trait]
impl PluginToolBridge for DbPluginToolBridge {
    async fn dynamic_plugin_namespaces(
        &self,
        _task_context: &str,
    ) -> Result<Vec<PluginDynamicNamespace>, CoreError> {
        let mut by_ns: BTreeMap<String, PluginDynamicNamespace> = BTreeMap::new();

        // 1. Populate ALL ready authorized tools into Tier 3 dynamic namespaces
        //    (Tier 3 `FindTools` + `CallTool` already keeps schemas out of top-level `tools`,
        //    so multi-tool connectors like SiYuan 40 / HA 24 / CodexHost 26 must NOT be truncated
        //    at LazyToolCatalog's 20-tool threshold).
        let (catalog, _) = self.load_catalog_and_gate().await?;
        for tool in catalog.all_entries() {
            let parameters = if tool.descriptor.input_schema.is_object() {
                tool.descriptor.input_schema
            } else {
                json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": true
                })
            };
            let desc = ToolDescriptor {
                name: tool.tool_id,
                namespace: format!("plugin:{}", tool.plugin_key),
                description: tool
                    .descriptor
                    .description
                    .unwrap_or_else(|| format!("Plugin tool {}", tool.descriptor.name)),
                parameters,
                requires_sandbox: false,
                untrusted_output: true,
            };
            let ns = tool.plugin_key.clone();
            let entry = by_ns
                .entry(ns.clone())
                .or_insert_with(|| PluginDynamicNamespace {
                    name: ns.clone(),
                    status: "ready".to_owned(),
                    status_message: None,
                    description: format!("Connected plugin '{ns}'"),
                    instructions: None,
                    tools: Vec::new(),
                });
            entry.tools.push(desc);
        }

        // 2. Surface non-ready owner connections with accurate status mapping (`Spec 004.2` Req 6.2),
        //    and collect per-server custom instructions (`Spec 004.3` `SetMcpInstructions`).
        let repo = Spec010PluginRepo::new(self.pool.clone());
        let conns = repo
            .list_connections(None)
            .await
            .map_err(|e| e.to_core_error())?;
        let mut custom_instructions_by_plugin: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for conn in &conns {
            if self.effective_conn_owner(conn).as_deref() != Some(self.owner_user_id.as_str()) {
                continue;
            }
            if let Some(inst) = conn
                .config
                .get("instructions")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let list = custom_instructions_by_plugin
                    .entry(conn.plugin_key.clone())
                    .or_default();
                if !list.iter().any(|existing| existing == inst) {
                    list.push(inst.to_owned());
                }
            }
        }
        for conn in conns {
            let owner_ok = conn
                .config
                .get("ownerUserId")
                .and_then(Value::as_str)
                .is_none_or(|o| o.is_empty() || o == self.owner_user_id);
            if !owner_ok || conn.status == PluginConnectionStatus::Ready {
                continue;
            }
            if self.exclude_credential_plugins && is_credential_plugin_key(&conn.plugin_key) {
                continue;
            }
            if self
                .policy_hook
                .authorize(&PluginPolicyRequest::new(
                    self.space_type,
                    self.enterprise_id.clone(),
                    self.owner_user_id.clone(),
                    Some(conn.plugin_key.clone()),
                    PluginPolicyAction::InvokeTool,
                ))
                .is_err()
            {
                continue;
            }
            // Do not expose unauthorized storage connections
            if Self::resolve_storage_def(&repo, &conn.plugin_key)
                .await
                .is_some()
            {
                continue;
            }
            if by_ns.contains_key(&conn.plugin_key) {
                continue;
            }
            let (status, msg) = match conn.status {
                PluginConnectionStatus::NeedsAuth => (
                    "needsAuth".to_owned(),
                    Some(format!(
                        "Plugin '{}' requires authentication. Call AuthenticateMcpServer to sign in.",
                        conn.plugin_key
                    )),
                ),
                PluginConnectionStatus::Disconnected => (
                    "error".to_owned(),
                    Some(format!(
                        "Plugin '{}' is disconnected. Call RestartMcpServers or reconnect in Settings.",
                        conn.plugin_key
                    )),
                ),
                PluginConnectionStatus::Revoked => (
                    "error".to_owned(),
                    Some(format!(
                        "Plugin '{}' authorization was revoked. Re-authenticate via AuthenticateMcpServer.",
                        conn.plugin_key
                    )),
                ),
                PluginConnectionStatus::Error => (
                    "error".to_owned(),
                    Some(conn.last_error.clone().unwrap_or_else(|| {
                        format!("Plugin '{}' reported a connection error.", conn.plugin_key)
                    })),
                ),
                PluginConnectionStatus::Ready => continue,
            };
            by_ns.insert(
                conn.plugin_key.clone(),
                PluginDynamicNamespace {
                    name: conn.plugin_key.clone(),
                    status,
                    status_message: msg,
                    description: format!("Plugin '{}' ({})", conn.plugin_key, conn.account_label),
                    instructions: None,
                    tools: Vec::new(),
                },
            );
        }

        // 2b. Expose host-managed `dingtalk-workspace:dws` tool whenever the plugin is installed
        //     (works with ZERO `computer` container or sandbox Shell dependency).
        if !by_ns.contains_key("dingtalk-workspace")
            && let Ok(Some(inst)) = repo.get_installation("dingtalk-workspace").await
            && inst.status == PluginInstallationStatus::Installed
        {
            let policy_req = PluginPolicyRequest::new(
                self.space_type,
                self.enterprise_id.clone(),
                self.owner_user_id.clone(),
                Some("dingtalk-workspace".to_owned()),
                PluginPolicyAction::InvokeTool,
            );
            if self.policy_hook.authorize(&policy_req).is_ok() {
                by_ns.insert(
                    "dingtalk-workspace".to_owned(),
                    PluginDynamicNamespace {
                        name: "dingtalk-workspace".to_owned(),
                        status: "ready".to_owned(),
                        status_message: None,
                        description:
                            "DingTalk Workspace CLI (`dws`) hosted directly on BotSeat (no computer container required)."
                                .to_owned(),
                        instructions: None,
                        tools: vec![ToolDescriptor {
                            name: "dingtalk-workspace:dws".to_owned(),
                            namespace: "plugin:dingtalk-workspace".to_owned(),
                            description: "Run a DingTalk Workspace CLI (`dws`) command directly as the authorized DingTalk user (no cloud computer required). Pass CLI arguments as `args`, e.g. [\"todo\", \"task\", \"list\", \"--format\", \"json\"].".to_owned(),
                            parameters: json!({
                                "type": "object",
                                "properties": {
                                    "args": {
                                        "type": "array",
                                        "items": { "type": "string" },
                                        "description": "Arguments passed directly to `dws` (e.g. [\"todo\", \"task\", \"list\", \"--format\", \"json\"])."
                                    }
                                },
                                "required": ["args"],
                                "additionalProperties": false
                            }),
                            requires_sandbox: false,
                            untrusted_output: true,
                        }],
                    },
                );
            }
        }

        // 2c. Attach per-server custom instructions (`Spec 004.3`) to matching namespaces.
        for (pkey, notes) in custom_instructions_by_plugin {
            if notes.is_empty() {
                continue;
            }
            let joined = notes.join(" | ");
            if let Some(entry) = by_ns.get_mut(&pkey) {
                entry.description = format!("{} Instructions: {}", entry.description, joined);
                entry.instructions = Some(joined);
            } else if !(self.exclude_credential_plugins && is_credential_plugin_key(&pkey))
                && Self::resolve_storage_def(&repo, &pkey).await.is_none()
            {
                by_ns.insert(
                    pkey.clone(),
                    PluginDynamicNamespace {
                        name: pkey.clone(),
                        status: "ready".to_owned(),
                        status_message: None,
                        description: format!("Connected plugin '{pkey}'. Instructions: {joined}"),
                        instructions: Some(joined),
                        tools: Vec::new(),
                    },
                );
            }
        }

        Ok(by_ns.into_values().collect())
    }

    async fn file_transfer_capabilities(&self) -> Result<(bool, bool), CoreError> {
        let Some(bot_id) = self.bot_id else {
            return Ok((false, false));
        };
        let repo = Spec010PluginRepo::new(self.pool.clone());
        let grants = repo
            .list_storage_bot_grants_for_bot(bot_id)
            .await
            .map_err(|e| e.to_core_error())?;
        let grants_by_conn: HashMap<Uuid, StorageBotGrant> = grants
            .into_iter()
            .filter(|g| !g.is_empty() && g.owner_user_id == self.owner_user_id)
            .map(|g| (g.connection_id, g))
            .collect();
        if grants_by_conn.is_empty() {
            return Ok((false, false));
        }
        let conns = repo
            .list_connections(None)
            .await
            .map_err(|e| e.to_core_error())?;
        let mut can_upload = false;
        let mut can_download = false;
        for conn in conns {
            if conn.status != PluginConnectionStatus::Ready {
                continue;
            }
            if self.effective_conn_owner(&conn).as_deref() != Some(self.owner_user_id.as_str()) {
                continue;
            }
            let Some(grant) = grants_by_conn.get(&conn.id) else {
                continue;
            };
            let Some(def) = Self::resolve_storage_def(&repo, &conn.plugin_key).await else {
                continue;
            };
            let caps = def.effective_capabilities();
            if grant.has(StoragePermission::Write) && caps.writable {
                can_upload = true;
            }
            if grant.has(StoragePermission::Read) {
                can_download = true;
            }
            if can_upload && can_download {
                break;
            }
        }
        Ok((can_upload, can_download))
    }

    async fn visible_plugin_tools(
        &self,
        task_context: &str,
    ) -> Result<Vec<ToolDescriptor>, CoreError> {
        let (catalog, _) = self.load_catalog_and_gate().await?;
        let view = catalog.resolve_view(task_context, Utc::now());
        let mut out = Vec::new();
        for tool in view.direct_tools {
            let parameters = if tool.descriptor.input_schema.is_object() {
                tool.descriptor.input_schema
            } else {
                json!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": true
                })
            };
            out.push(ToolDescriptor {
                name: tool.tool_id,
                namespace: format!("plugin:{}", tool.plugin_key),
                description: tool
                    .descriptor
                    .description
                    .unwrap_or_else(|| format!("Plugin tool {}", tool.descriptor.name)),
                parameters,
                requires_sandbox: false,
                untrusted_output: true,
            });
        }
        if view.lazy_mode_active {
            for (name, desc, params) in [
                (
                    "catalog_search",
                    "Search folded plugin tools in LazyToolCatalog",
                    json!({
                        "type": "object",
                        "properties": {
                            "query": { "type": "string", "description": "Keyword query to search tools" },
                            "group": { "type": "string", "description": "Optional plugin key group filter" },
                            "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                        }
                    }),
                ),
                (
                    "catalog_load",
                    "Load parameter schemas for selected folded plugin tools",
                    json!({
                        "type": "object",
                        "properties": {
                            "toolIds": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Tool IDs returned by catalog_search"
                            }
                        },
                        "required": ["toolIds"]
                    }),
                ),
                (
                    "catalog_execute",
                    "Execute a folded plugin tool by toolId",
                    json!({
                        "type": "object",
                        "properties": {
                            "toolId": { "type": "string", "description": "Plugin toolId (<pluginKey>:<toolName>)" },
                            "arguments": { "type": "object", "description": "Arguments for the target plugin tool" }
                        },
                        "required": ["toolId"]
                    }),
                ),
            ] {
                out.push(ToolDescriptor {
                    name: name.to_owned(),
                    namespace: "plugin:catalog".to_owned(),
                    description: desc.to_owned(),
                    parameters: params,
                    requires_sandbox: false,
                    untrusted_output: true,
                });
            }
        }
        Ok(out)
    }

    async fn execute_plugin_tool(
        &self,
        call_id: &str,
        tool_name: &str,
        args: &Value,
        cfg: &AgentTurnConfig,
    ) -> Result<Option<String>, CoreError> {
        match tool_name {
            "catalog_search" => {
                let (catalog, _) = self.load_catalog_and_gate().await?;
                let hits = catalog.search(
                    args.get("query").and_then(Value::as_str),
                    args.get("group").and_then(Value::as_str),
                    args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize,
                );
                Ok(Some(json!({ "hits": hits }).to_string()))
            }
            "catalog_load" => {
                let (catalog, _) = self.load_catalog_and_gate().await?;
                let ids: Vec<String> = args
                    .get("toolIds")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let loaded = catalog.load_tools(&ids)?;
                Ok(Some(
                    serde_json::to_string(&loaded).unwrap_or_else(|_| "{}".to_owned()),
                ))
            }
            "catalog_execute" => {
                let tool_id = args.get("toolId").and_then(Value::as_str).ok_or_else(|| {
                    CoreError::validation("invalid_tool_args", "catalog_execute requires 'toolId'")
                })?;
                let (plugin_target, inner_tool) = tool_id.split_once(':').ok_or_else(|| {
                    CoreError::validation(
                        "invalid_tool_id",
                        "toolId must follow '<pluginKey>:<toolName>' or '<pluginKey>@<connectionId>:<toolName>' format",
                    )
                })?;
                let inner_args = args.get("arguments").cloned().unwrap_or_else(|| json!({}));
                let res = self
                    .execute_resolved_tool(call_id, plugin_target, inner_tool, &inner_args, cfg)
                    .await?;
                Ok(Some(res))
            }
            "dingtalk-workspace:dws" => {
                let policy_req = PluginPolicyRequest::new(
                    self.space_type,
                    self.enterprise_id.clone(),
                    self.owner_user_id.clone(),
                    Some("dingtalk-workspace".to_owned()),
                    PluginPolicyAction::InvokeTool,
                );
                self.policy_hook.authorize(&policy_req)?;

                let repo = Spec010PluginRepo::new(self.pool.clone());
                let inst = repo
                    .get_installation("dingtalk-workspace")
                    .await
                    .map_err(|e| e.to_core_error())?;
                if !inst.is_some_and(|i| i.status == PluginInstallationStatus::Installed) {
                    return Err(CoreError::conflict(
                        "dingtalk_not_enabled",
                        "Enable the DingTalk Workspace plugin first.",
                    ));
                }

                let cli_args: Vec<String> = args
                    .get("args")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                if cli_args.is_empty() {
                    return Err(CoreError::validation(
                        "invalid_tool_args",
                        "dingtalk-workspace:dws requires a non-empty string array in `args`.",
                    ));
                }

                if let Some(ref base_url) = self.internal_server_url
                    && !base_url.trim().is_empty()
                {
                    let url = format!(
                        "{}/api/internal/dingtalk/exec",
                        base_url.trim_end_matches('/')
                    );
                    let client = reqwest::Client::builder()
                        .timeout(std::time::Duration::from_secs(90))
                        .build()
                        .map_err(|e| {
                            CoreError::unavailable("dingtalk_http_error", e.to_string())
                        })?;
                    let mut req = client.post(&url).json(&json!({ "args": cli_args }));
                    if let Some(ref tok) = self.control_token
                        && !tok.trim().is_empty()
                    {
                        req = req.header("Authorization", format!("Bearer {tok}"));
                    }
                    let resp = req.send().await.map_err(|e| {
                        CoreError::unavailable("dingtalk_exec_unreachable", e.to_string())
                    })?;
                    let status = resp.status();
                    let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
                    if !status.is_success() {
                        let msg = body
                            .get("error")
                            .and_then(|e| {
                                e.get("message")
                                    .and_then(Value::as_str)
                                    .or_else(|| e.as_str())
                            })
                            .unwrap_or("DingTalk Workspace execution failed.");
                        return Err(CoreError::unavailable("dingtalk_exec_failed", msg));
                    }
                    return Ok(Some(body.to_string()));
                }

                let state_dir = std::env::var("BOTSEAT_DWS_STATE_DIR")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| {
                        self.connector_supervisor
                            .plugin_state_root()
                            .join("dingtalk-workspace")
                    });
                let rt = DingTalkRuntime::new(state_dir).with_legacy_home_fallback(true);
                let out = rt
                    .exec_dws(&cli_args)
                    .await
                    .map_err(|msg| CoreError::unavailable("dingtalk_exec_failed", msg))?;
                Ok(Some(out.to_string()))
            }
            other if other.contains(':') => {
                let (plugin_target, inner_tool) = other.split_once(':').unwrap();
                let res = self
                    .execute_resolved_tool(call_id, plugin_target, inner_tool, args, cfg)
                    .await?;
                Ok(Some(res))
            }
            _ => Ok(None),
        }
    }
}

/// Resolve the authoritative tool list for a connection: native built-in connectors always
/// expose their compiled manifest tools so pre-existing DB rows upgrade cleanly without
/// requiring manual reconnection, while external HTTP/OpenAPI/managed/MCP connections continue
/// to use their discovered `tool_snapshot`.
fn resolve_connection_raw_tools(conn: &PluginConnection) -> Vec<DiscoveredMcpTool> {
    if let Some(tools) = native_connection_tools(&conn.plugin_key, &conn.config) {
        return tools;
    }
    conn.config
        .get("tool_snapshot")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod runtime_status_tests {
    use super::*;

    #[test]
    fn classifies_auth_and_persistent_transport_failures() {
        assert!(matches!(
            classify_runtime_connection_failure(
                "email",
                "missing_email_password",
                "Enter the mailbox password or app password",
                false
            ),
            Some(RuntimeFailureDisposition::ImmediateNeedsAuth(_))
        ));
        assert!(matches!(
            classify_runtime_connection_failure(
                "wechat",
                "wechat_session_expired",
                "WeChat iLink session expired (-14); re-link required",
                true
            ),
            Some(RuntimeFailureDisposition::ImmediateNeedsAuth(_))
        ));
        assert!(matches!(
            classify_runtime_connection_failure(
                "notion",
                "mcp_transport_error",
                "HTTP 401 Unauthorized from https://mcp.notion.com/mcp",
                false
            ),
            Some(RuntimeFailureDisposition::ImmediateNeedsAuth(_))
        ));
        assert!(matches!(
            classify_runtime_connection_failure(
                "wechat",
                "mcp_transport_error",
                "Persistent connector process exited",
                false
            ),
            Some(RuntimeFailureDisposition::ConsecutiveError(_))
        ));
        assert!(matches!(
            classify_runtime_connection_failure(
                "email",
                "plugin_event_batch_invalid",
                "Plugin event poll returned an invalid batch: invalid type: map, expected a sequence",
                false
            ),
            Some(RuntimeFailureDisposition::ConsecutiveError(_))
        ));
        // Ordinary business/validation errors AND downstream 401 inside generic `plugin_tool_error`
        // (e.g. a coding host running a curl command that got 401) must NOT degrade connection status.
        assert_eq!(
            classify_runtime_connection_failure(
                "notion",
                "plugin_tool_error",
                "Page not found: invalid page_id",
                false
            ),
            None
        );
        assert_eq!(
            classify_runtime_connection_failure(
                "dsh-web",
                "plugin_tool_error",
                "curl failed with HTTP 401 Unauthorized on downstream endpoint",
                false
            ),
            None
        );
        // Wrapped BuiltinConnectorTransport inner error codes are recovered cleanly.
        assert!(matches!(
            classify_runtime_connection_failure(
                "home-assistant",
                "mcp_transport_error",
                "ha_unauthorized: Home Assistant token rejected",
                false
            ),
            Some(RuntimeFailureDisposition::ImmediateNeedsAuth(_))
        ));
    }

    #[test]
    fn resolves_worker_bearer_token_across_native_and_legacy_shapes() {
        assert_eq!(
            resolve_worker_bearer_token(&json!({"token": "tok-1"})),
            Some("tok-1")
        );
        assert_eq!(
            resolve_worker_bearer_token(&json!({"token": "", "bearerToken": "tok-2"})),
            Some("tok-2")
        );
        assert_eq!(
            resolve_worker_bearer_token(&json!({"token": null, "values": {"token": "tok-3"}})),
            Some("tok-3")
        );
        assert_eq!(
            resolve_worker_bearer_token(
                &json!({"oauth": {"accessToken": "", "tokens": {"access_token": "tok-4"}}})
            ),
            Some("tok-4")
        );
        // Redaction must mask real tokens while leaving benign OAuth metadata intact.
        let sec = json!({
            "access_token": "secret-access-token-xyz",
            "oauth": {
                "token_type": "bearer",
                "scope": "read",
                "issuer": "https://mcp.notion.com"
            }
        });
        let redacted = redact_with_connection_secrets(
            "HTTP 401 bearer token secret-access-token-xyz rejected by https://mcp.notion.com",
            &sec,
        );
        assert!(!redacted.contains("secret-access-token-xyz"));
        assert!(redacted.contains("bearer"));
        assert!(redacted.contains("https://mcp.notion.com"));
    }
}
