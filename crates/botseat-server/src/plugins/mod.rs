//! Spec 010 HTTP routes, lifecycle services, OAuth 2.1 / Device Link, External Drafts,
//! Bitwarden per-read approval gate, signed webhooks, and Requirement 9 Platform Leverage.

pub mod bot_tools;
pub mod connections;
pub mod dingtalk;
pub mod drafts_and_bitwarden;
pub mod dsh_pairing;
pub mod lifecycle;
pub mod managed_snapshot;
pub mod oauth_and_device;
pub mod online_directory;
pub mod online_github;
pub mod online_modelscope;
pub mod online_stats;
pub mod slack_chrome;
pub mod storage_routes;
pub mod storage_service;
pub mod webhooks_and_catalog;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::{DefaultBodyLimit, Extension, Path, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::enums::SettingsNamespace;
use botseat_core::models::PluginConnection;
use botseat_core::{
    DefaultEnterprisePluginPolicyHook, EnterprisePluginPolicyHook, PluginPolicyAction,
    PluginPolicyRequest,
};
use botseat_db::{IdentityRepo, decrypt_secret, encrypt_secret};
use botseat_plugins::lazy_catalog::LazyCatalogConfig;
use botseat_plugins::managed_catalog::{
    COMPOSIO_DEFAULT_API_BASE, COMPOSIO_PERSONAL_MCP_URL, ComposioConfig, ComposioMode,
    PIPEDREAM_DEFAULT_API_BASE, PIPEDREAM_DEFAULT_MCP_URL, PipedreamConfig,
};
use botseat_plugins::permission_gate::{ToolPermissionGate, ToolPermissionMode};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Resolved OAuth callback delivery mode for a plugin connection (`Spec 012` C3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OAuthCallbackMode {
    Desktop,
    Server,
    Manual,
}

impl OAuthCallbackMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Server => "server",
            Self::Manual => "manual",
        }
    }
}

/// Single-use OAuth 2.1 state record bound to initiating user/session & connection.
#[derive(Debug, Clone)]
pub struct PendingOAuthState {
    pub connection_id: Uuid,
    pub owner_user_id: String,
    pub session_id: Option<String>,
    pub code_verifier: String,
    pub redirect_uri: String,
    pub token_endpoint: Option<String>,
    pub client_id: String,
    pub scope: Option<String>,
    pub issuer: Option<String>,
    pub resource: Option<String>,
    pub token_endpoint_auth_method: Option<String>,
    pub dynamic_client_secret: Option<String>,
    pub dynamic_mcp_oauth: bool,
    pub callback_mode: OAuthCallbackMode,
    pub authorization_url: String,
    pub mobile_handoff: bool,
    pub expires_at: DateTime<Utc>,
}

/// Two-stage plugin file transfer state (`prepare` -> `execute` -> `completed` | `uncertain`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedFileTransfer {
    pub call_id: String,
    pub connection_id: Uuid,
    pub direction: String,
    pub asset_sha256: String,
    pub byte_size: u64,
    pub fingerprint: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

/// Ephemeral server-side secure-fill lease holding a real decrypted Bitwarden or 1Password
/// credential fetched after owner approval so plaintext NEVER leaves the server-to-computer
/// secure-fill boundary. Secret `value` is redacted in `Debug` and zeroized on `Drop`.
#[derive(Clone)]
pub struct SecureFillLease {
    pub reference: String,
    pub handle: String,
    pub owner_user_id: String,
    pub bot_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    pub approval_id: Option<Uuid>,
    pub provider: String,
    pub connection_id: Uuid,
    pub item_id: String,
    pub target_hostname: String,
    pub field: String,
    pub value: String,
    pub expires_at: DateTime<Utc>,
}

impl Drop for SecureFillLease {
    fn drop(&mut self) {
        botseat_plugins::connectors::bitwarden::zeroize_string(&mut self.value);
    }
}

impl std::fmt::Debug for SecureFillLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecureFillLease")
            .field("reference", &self.reference)
            .field("handle", &self.handle)
            .field("owner_user_id", &self.owner_user_id)
            .field("bot_id", &self.bot_id)
            .field("run_id", &self.run_id)
            .field("approval_id", &self.approval_id)
            .field("provider", &self.provider)
            .field("connection_id", &self.connection_id)
            .field("item_id", &self.item_id)
            .field("target_hostname", &self.target_hostname)
            .field("field", &self.field)
            .field("value", &"[REDACTED]")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Ephemeral resolved secret returned strictly over `/api/internal/secure-fill/resolve`.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedSecureFill {
    pub value: String,
    pub field: String,
    pub target_hostname: String,
    pub provider: String,
}

impl Drop for ResolvedSecureFill {
    fn drop(&mut self) {
        botseat_plugins::connectors::bitwarden::zeroize_string(&mut self.value);
    }
}

impl std::fmt::Debug for ResolvedSecureFill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedSecureFill")
            .field("value", &"[REDACTED]")
            .field("field", &self.field)
            .field("target_hostname", &self.target_hostname)
            .field("provider", &self.provider)
            .finish()
    }
}

/// Shared in-process state for Spec 010 plugin routes & runtime gates.
/// Persistent OpenAPI specs, lazy catalog pin overrides, and permission gate overrides
/// are stored in PG17 (`plugin_connections.config` & `system_settings('tool_catalog')`).
pub struct PluginServerState {
    pub policy_hook: Arc<dyn EnterprisePluginPolicyHook>,
    pub oauth_states: Mutex<HashMap<String, PendingOAuthState>>,
    pub file_transfers: Mutex<HashMap<String, PreparedFileTransfer>>,
    pub secure_fill_leases: Mutex<HashMap<String, SecureFillLease>>,
    pub slack_chrome_selections:
        Mutex<HashMap<String, slack_chrome::PendingSlackWorkspaceSelection>>,
    pub dsh_pairing_active: Mutex<std::collections::HashSet<Uuid>>,
}

impl Default for PluginServerState {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginServerState {
    pub fn new() -> Self {
        Self {
            policy_hook: Arc::new(DefaultEnterprisePluginPolicyHook::new()),
            oauth_states: Mutex::new(HashMap::new()),
            file_transfers: Mutex::new(HashMap::new()),
            secure_fill_leases: Mutex::new(HashMap::new()),
            slack_chrome_selections: Mutex::new(HashMap::new()),
            dsh_pairing_active: Mutex::new(std::collections::HashSet::new()),
        }
    }

    pub fn insert_secure_fill_lease(&self, lease: SecureFillLease) {
        let now = Utc::now();
        let mut leases = self.secure_fill_leases.lock().expect("secure_fill_leases");
        leases.retain(|_, l| l.expires_at > now);
        leases.insert(lease.reference.clone(), lease.clone());
        leases.insert(lease.handle.clone(), lease);
    }

    pub fn resolve_secure_fill_references(
        &self,
        bot_id: Uuid,
        bot_owner_user_id: &str,
        run_id: Option<Uuid>,
        references: &[String],
        consume: bool,
    ) -> HashMap<String, ResolvedSecureFill> {
        let now = Utc::now();
        let mut leases = self.secure_fill_leases.lock().expect("secure_fill_leases");
        leases.retain(|_, l| l.expires_at > now);

        let mut resolved = HashMap::new();
        for raw_ref in references {
            let trimmed = raw_ref.trim();
            if let Some(lease) = leases.get(trimmed).cloned() {
                // Always verify resolving bot belongs to the lease owner (prevents cross-user
                // access even when `lease.bot_id` is None).
                if lease.owner_user_id != bot_owner_user_id {
                    continue;
                }
                if lease.bot_id.is_some_and(|bound| bound != bot_id) {
                    continue;
                }
                if let Some(bound_run) = lease.run_id
                    && run_id != Some(bound_run)
                {
                    continue;
                }
                resolved.insert(
                    trimmed.to_owned(),
                    ResolvedSecureFill {
                        value: lease.value.clone(),
                        field: lease.field.clone(),
                        target_hostname: lease.target_hostname.clone(),
                        provider: lease.provider.clone(),
                    },
                );
                if consume {
                    leases.remove(&lease.reference);
                    leases.remove(&lease.handle);
                }
            }
        }
        resolved
    }

    /// Purge all active secure-fill leases belonging to a credential connection
    /// (called on connection disconnect, delete, or reconfiguration).
    pub fn purge_connection_leases(&self, connection_id: Uuid) -> usize {
        let mut leases = self.secure_fill_leases.lock().expect("secure_fill_leases");
        let before = leases.len();
        leases.retain(|_, l| l.connection_id != connection_id);
        before.saturating_sub(leases.len())
    }

    /// Purge all active secure-fill leases issued under a revoked approval.
    pub fn purge_approval_leases(&self, approval_id: Uuid) -> usize {
        let mut leases = self.secure_fill_leases.lock().expect("secure_fill_leases");
        let before = leases.len();
        leases.retain(|_, l| l.approval_id != Some(approval_id));
        before.saturating_sub(leases.len())
    }

    /// Purge active secure-fill leases scoped to a bot turn on turn end or cancel.
    /// When `run_id` is `Some(rid)`, only leases bound to `Some(rid)` are purged (preserving
    /// unrelated HTTP-issued leases with `run_id == None`); `None` purges all leases for `bot_id`.
    pub fn purge_run_leases(&self, bot_id: Uuid, run_id: Option<Uuid>) -> usize {
        let mut leases = self.secure_fill_leases.lock().expect("secure_fill_leases");
        let before = leases.len();
        leases.retain(|_, l| {
            let matches_bot = l.bot_id == Some(bot_id);
            let matches_run = match run_id {
                Some(rid) => l.run_id == Some(rid),
                None => true,
            };
            !(matches_bot && matches_run)
        });
        before.saturating_sub(leases.len())
    }

    pub fn with_policy_hook(policy_hook: Arc<dyn EnterprisePluginPolicyHook>) -> Self {
        Self {
            policy_hook,
            ..Self::new()
        }
    }

    /// Evaluate the unified enterprise plugin policy hook across all management/runtime entrypoints.
    pub fn check_policy(
        &self,
        auth: &AuthContext,
        plugin_key: Option<&str>,
        action: PluginPolicyAction,
    ) -> ApiResult<()> {
        let req = PluginPolicyRequest::new(
            auth.space_type,
            auth.enterprise_id.clone(),
            auth.user_id.clone(),
            plugin_key.map(str::to_owned),
            action,
        );
        self.policy_hook.authorize(&req)?;
        Ok(())
    }
}

/// Enforce strict owner isolation on a `plugin_connections` row (`P1-3` & `Spec 017` §4.1).
/// In Enterprise space, missing `ownerUserId` fails closed.
pub fn ensure_connection_owner(conn: &PluginConnection, auth: &AuthContext) -> ApiResult<()> {
    match conn
        .config
        .get("ownerUserId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(owner) if owner == auth.user_id => Ok(()),
        Some(_) => Err(ApiError::forbidden(
            "connection_owner_forbidden",
            "Plugin connection belongs to another user",
        )),
        None if auth.space_type == botseat_core::enums::SpaceType::Enterprise => {
            Err(ApiError::forbidden(
                "connection_owner_missing",
                "Enterprise plugin connection is missing authoritative ownerUserId",
            ))
        }
        None => Ok(()),
    }
}

/// Returns whether a `plugin_connections` row is visible to `auth` in list/catalog views (`P1-3`).
pub fn connection_visible_to(conn: &PluginConnection, auth: &AuthContext) -> bool {
    match conn
        .config
        .get("ownerUserId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(owner) => owner == auth.user_id,
        None => auth.space_type != botseat_core::enums::SpaceType::Enterprise,
    }
}

/// Canonical deterministic JSON serialization (sorted object keys) for `argsHash` computation.
pub fn canonical_json_string(value: &Value) -> String {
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

/// Load persisted per-owner `LazyCatalogConfig` and `ToolPermissionGate` from
/// `system_settings(namespace = 'tool_catalog')` (`P1-2`, zero new tables).
pub async fn load_owner_tool_catalog_state(
    pool: &PgPool,
    owner_user_id: &str,
) -> ApiResult<(LazyCatalogConfig, ToolPermissionGate)> {
    let setting = IdentityRepo::new(pool.clone())
        .get_setting(SettingsNamespace::ToolCatalog)
        .await?;
    let Some(root) = setting.map(|s| s.value) else {
        return Ok((LazyCatalogConfig::default(), ToolPermissionGate::new()));
    };
    let owner_obj = root
        .get("owners")
        .and_then(|o| o.get(owner_user_id))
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
    Ok((lazy_cfg, gate))
}

/// Atomically persist per-owner `LazyCatalogConfig` into `system_settings(namespace = 'tool_catalog')`
/// using a single PostgreSQL `INSERT ... ON CONFLICT DO UPDATE` with `jsonb_set` (zero lost updates under concurrency, `P2-1`).
pub async fn save_owner_lazy_catalog_config(
    pool: &PgPool,
    owner_user_id: &str,
    cfg: &LazyCatalogConfig,
) -> ApiResult<Value> {
    let cfg_val = serde_json::to_value(cfg).unwrap_or_else(|_| json!({}));
    sqlx::query(
        r#"
        INSERT INTO system_settings (namespace, value, updated_at)
        VALUES (
            $1,
            jsonb_build_object(
                'owners',
                jsonb_build_object($2::text, jsonb_build_object('lazyCatalog', $3::jsonb))
            ),
            now()
        )
        ON CONFLICT (namespace) DO UPDATE SET
            value = jsonb_set(
                CASE
                    WHEN jsonb_typeof(system_settings.value) = 'object'
                         AND jsonb_typeof(system_settings.value->'owners') = 'object'
                    THEN system_settings.value
                    ELSE jsonb_build_object('owners', '{}'::jsonb)
                END,
                ARRAY['owners', $2::text],
                COALESCE(
                    CASE
                        WHEN jsonb_typeof(system_settings.value->'owners'->$2::text) = 'object'
                        THEN system_settings.value->'owners'->$2::text
                        ELSE '{}'::jsonb
                    END,
                    '{}'::jsonb
                ) || jsonb_build_object('lazyCatalog', $3::jsonb),
                true
            ),
            updated_at = now()
        "#,
    )
    .bind(SettingsNamespace::ToolCatalog.as_str())
    .bind(owner_user_id)
    .bind(&cfg_val)
    .execute(pool)
    .await?;
    Ok(cfg_val)
}

/// Atomically persist one or more per-owner `ToolPinMode` overrides (and optional threshold)
/// into `system_settings(namespace = 'tool_catalog')` using a single PostgreSQL
/// `INSERT ... ON CONFLICT DO UPDATE ... RETURNING` statement (zero lost updates under concurrency).
pub async fn save_owner_tool_pin_overrides(
    pool: &PgPool,
    owner_user_id: &str,
    tool_ids: &[String],
    mode: botseat_plugins::lazy_catalog::ToolPinMode,
    threshold: Option<usize>,
) -> ApiResult<Value> {
    let default_threshold = LazyCatalogConfig::default().threshold as i64;
    let next_threshold = threshold.map(|t| t.max(1) as i64);

    let mut clean_ids: Vec<String> = Vec::with_capacity(tool_ids.len());
    let mut seen = std::collections::HashSet::with_capacity(tool_ids.len());
    for raw in tool_ids {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            clean_ids.push(trimmed.to_string());
        }
    }

    let is_auto = mode == botseat_plugins::lazy_catalog::ToolPinMode::Auto;
    let patch_val = if is_auto {
        json!({})
    } else {
        let mode_val = serde_json::to_value(mode).unwrap_or_else(|_| json!("auto"));
        let mut patch = serde_json::Map::with_capacity(clean_ids.len());
        for id in &clean_ids {
            patch.insert(id.clone(), mode_val.clone());
        }
        Value::Object(patch)
    };
    let remove_keys: Vec<String> = if is_auto { clean_ids } else { Vec::new() };

    let row: (Value,) = sqlx::query_as(
        r#"
        INSERT INTO system_settings (namespace, value, updated_at)
        VALUES (
            $1,
            jsonb_build_object(
                'owners',
                jsonb_build_object(
                    $2::text,
                    jsonb_build_object(
                        'lazyCatalog',
                        jsonb_build_object(
                            'threshold', COALESCE($5::bigint, $6::bigint),
                            'pinOverrides', $3::jsonb
                        )
                    )
                )
            ),
            now()
        )
        ON CONFLICT (namespace) DO UPDATE SET
            value = jsonb_set(
                CASE
                    WHEN jsonb_typeof(system_settings.value) = 'object'
                         AND jsonb_typeof(system_settings.value->'owners') = 'object'
                    THEN system_settings.value
                    ELSE jsonb_build_object('owners', '{}'::jsonb)
                END,
                ARRAY['owners', $2::text],
                COALESCE(
                    CASE
                        WHEN jsonb_typeof(system_settings.value->'owners'->$2::text) = 'object'
                        THEN system_settings.value->'owners'->$2::text
                        ELSE '{}'::jsonb
                    END,
                    '{}'::jsonb
                ) || jsonb_build_object(
                    'lazyCatalog',
                    COALESCE(
                        CASE
                            WHEN jsonb_typeof(system_settings.value->'owners'->$2::text->'lazyCatalog') = 'object'
                            THEN system_settings.value->'owners'->$2::text->'lazyCatalog'
                            ELSE '{}'::jsonb
                        END,
                        '{}'::jsonb
                    )
                    || jsonb_build_object(
                        'threshold',
                        CASE
                            WHEN $5::bigint IS NOT NULL THEN to_jsonb($5::bigint)
                            WHEN jsonb_typeof(system_settings.value->'owners'->$2::text->'lazyCatalog'->'threshold') = 'number'
                            THEN system_settings.value->'owners'->$2::text->'lazyCatalog'->'threshold'
                            ELSE to_jsonb($6::bigint)
                        END,
                        'pinOverrides',
                        (
                            COALESCE(
                                CASE
                                    WHEN jsonb_typeof(system_settings.value->'owners'->$2::text->'lazyCatalog'->'pinOverrides') = 'object'
                                    THEN system_settings.value->'owners'->$2::text->'lazyCatalog'->'pinOverrides'
                                    ELSE '{}'::jsonb
                                END,
                                '{}'::jsonb
                            ) - $4::text[]
                        ) || $3::jsonb
                    )
                ),
                true
            ),
            updated_at = now()
        RETURNING value->'owners'->$2::text->'lazyCatalog'
        "#,
    )
    .bind(SettingsNamespace::ToolCatalog.as_str())
    .bind(owner_user_id)
    .bind(&patch_val)
    .bind(&remove_keys)
    .bind(next_threshold)
    .bind(default_threshold)
    .fetch_one(pool)
    .await?;
    Ok(row.0)
}

/// Resolve or materialize the on-disk content-addressed root directory (`PLUGIN_ROOT`)
/// for an installed plugin package (`Spec 010.6`). Returns `None` for manifest-only/built-in plugins.
pub async fn resolve_installed_package_root(
    state: &AppState,
    repo: &botseat_db::Spec010PluginRepo,
    plugin_key: &str,
) -> Option<PathBuf> {
    if let Ok(Some(inst)) = repo.get_installation(plugin_key).await {
        let p = PathBuf::from(&inst.install_path);
        if p.is_absolute() && p.is_dir() && p.join(".package.json").is_file() {
            return Some(p);
        }
    }
    if let Ok(Some(archive)) = repo.get_installation_package_archive(plugin_key).await {
        let cache = botseat_plugins::package_cache::PluginPackageCache::from_state_root(
            state.connector_supervisor.plugin_state_root(),
        );
        if let Ok(mat) = cache.materialize_zip(&archive) {
            return Some(mat.root_dir);
        }
    }
    None
}

/// Resolve generic `runtimeAssets` declared on a non-WhatsApp plugin manifest into
/// `BOTSEAT_RUNTIME_<NAME>` child environment entries (`Spec 010.6`).
pub async fn resolve_plugin_runtime_env(
    state: &AppState,
    manifest: Option<&botseat_plugins::manifest::PluginManifest>,
) -> ApiResult<BTreeMap<String, String>> {
    resolve_plugin_runtime_env_for_connection(state, manifest, None).await
}

/// Connection-aware variant of `resolve_plugin_runtime_env` so operator-configured overrides such
/// as `SIGNAL_CLI_PATH` (+ optional `JAVA_HOME`) in trusted `spec.env` or host process env bypass
/// musl/glibc download checks and are injected into `spec.env` before `env_clear()`.
pub async fn resolve_plugin_runtime_env_for_connection(
    state: &AppState,
    manifest: Option<&botseat_plugins::manifest::PluginManifest>,
    spec_env: Option<&BTreeMap<String, String>>,
) -> ApiResult<BTreeMap<String, String>> {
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
        let env = botseat_plugins::connectors::signal::resolve_signal_managed_runtime_env(
            state.connector_supervisor.plugin_state_root(),
            &m.runtime_assets,
            spec_env,
            skip_ephemeral_https,
        )
        .await?;
        return Ok(env);
    }
    if skip_ephemeral_https {
        return Ok(BTreeMap::new());
    }
    let cache = botseat_plugins::package_cache::ManagedRuntimeCache::from_state_root(
        state.connector_supervisor.plugin_state_root(),
    );
    let env = cache.resolve(&m.runtime_assets).await?;
    Ok(env)
}

/// Resolve the worker-hosted in-process `SupervisedConnectorTransport` for a persistent `stdio`
/// connector (such as `whatsapp`), returning `Ok(None)` when the connection is not a persistent
/// supervised connector (`Spec 010.5`, `FP-101`). Requires ZERO `botseat-computer` dependency.
/// Enforces Enterprise `stdio` prohibition for non-whitelisted persistent connectors, NEVER writes
/// decrypted secrets into persisted `supervisor.json` fields, and injects `BOTSEAT_RUNTIME_*`
/// assets when declared (`Spec 010.6`).
pub async fn resolve_persistent_connector_transport(
    state: &AppState,
    auth: &AuthContext,
    conn: &botseat_core::models::PluginConnection,
    conn_def: Option<&botseat_plugins::manifest::PluginConnectorDef>,
) -> ApiResult<Option<botseat_plugins::SupervisedConnectorTransport>> {
    let Some(mut spec) = botseat_plugins::mcp_client::build_persistent_connector_spec(
        conn.id,
        &conn.plugin_key,
        &conn.config,
        conn_def,
    ) else {
        return Ok(None);
    };
    if auth.space_type == botseat_core::enums::SpaceType::Enterprise
        && !botseat_plugins::mcp_client::is_enterprise_whitelisted_persistent_connector(
            &conn.plugin_key,
            &spec.command,
        )
    {
        return Err(ApiError::forbidden(
            "enterprise_stdio_forbidden",
            "Enterprise space strictly forbids executing non-whitelisted persistent stdio MCP subprocesses",
        ));
    }
    let repo = botseat_db::Spec010PluginRepo::new(state.pool.clone());
    let manifest = match botseat_plugins::connectors::find_builtin_manifest(&conn.plugin_key) {
        Some(m) => Some(m),
        None => repo
            .get_installation(&conn.plugin_key)
            .await
            .ok()
            .flatten()
            .and_then(|inst| {
                serde_json::from_value::<botseat_plugins::manifest::PluginManifest>(inst.manifest)
                    .ok()
            }),
    };
    let plugin_root = resolve_installed_package_root(state, &repo, &conn.plugin_key).await;
    // IMPORTANT (Spec 010.6 P0-3): NEVER pass decrypted secrets into `build_template_vars`
    // for persisted `PersistentConnectorSpec` so `supervisor.json` stays 100% secret-free.
    let empty_secrets = json!({});
    let vars = botseat_plugins::package_cache::build_template_vars_with_defaults(
        plugin_root.as_deref(),
        &conn.config,
        conn_def,
        manifest.as_ref(),
        &empty_secrets,
    );
    spec.command = botseat_plugins::package_cache::substitute_template(&spec.command, &vars);
    spec.args = spec
        .args
        .into_iter()
        .map(|a| botseat_plugins::package_cache::substitute_template(&a, &vars))
        .collect();
    if let Some(ref root) = plugin_root {
        spec.env
            .insert("BOTSEAT_PLUGIN_ROOT".to_owned(), root.display().to_string());
    }
    let runtime_env =
        resolve_plugin_runtime_env_for_connection(state, manifest.as_ref(), Some(&spec.env))
            .await?;
    for (k, v) in runtime_env {
        spec.env.insert(k, v);
    }
    // Inject decrypted secrets strictly into non-serialized memory-only `spec.secret_env`
    // (`#[serde(skip)]`, NEVER written to `supervisor.json`, redacted in `Debug`).
    if let Ok(secrets) = repo
        .decrypt_connection_secrets(conn, &state.config.auth_secret)
        .await
    {
        botseat_plugins::mcp_client::apply_persistent_connector_secrets(
            &mut spec, conn_def, &secrets,
        );
    }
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
    let transport = botseat_plugins::SupervisedConnectorTransport::new(
        Arc::clone(&state.connector_supervisor),
        spec,
        std::time::Duration::from_secs(45),
    );
    Ok(Some(transport))
}

/// Atomically persist one or more per-owner `ToolPermissionMode` overrides into
/// `system_settings(namespace = 'tool_catalog')` using a single PostgreSQL
/// `INSERT ... ON CONFLICT DO UPDATE` with JSONB merge (`||`) (zero lost updates under concurrency).
pub async fn save_owner_tool_permissions(
    pool: &PgPool,
    owner_user_id: &str,
    updates: &[(String, ToolPermissionMode)],
) -> ApiResult<()> {
    let mut patch = serde_json::Map::with_capacity(updates.len());
    for (tool_id, mode) in updates {
        let trimmed = tool_id.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mode_val = serde_json::to_value(mode).unwrap_or_else(|_| json!("ask"));
        patch.insert(trimmed.to_string(), mode_val);
    }
    if patch.is_empty() {
        return Ok(());
    }
    let patch_val = Value::Object(patch);
    sqlx::query(
        r#"
        INSERT INTO system_settings (namespace, value, updated_at)
        VALUES (
            $1,
            jsonb_build_object(
                'owners',
                jsonb_build_object(
                    $2::text,
                    jsonb_build_object('permissions', $3::jsonb)
                )
            ),
            now()
        )
        ON CONFLICT (namespace) DO UPDATE SET
            value = jsonb_set(
                CASE
                    WHEN jsonb_typeof(system_settings.value) = 'object'
                         AND jsonb_typeof(system_settings.value->'owners') = 'object'
                    THEN system_settings.value
                    ELSE jsonb_build_object('owners', '{}'::jsonb)
                END,
                ARRAY['owners', $2::text],
                COALESCE(
                    CASE
                        WHEN jsonb_typeof(system_settings.value->'owners'->$2::text) = 'object'
                        THEN system_settings.value->'owners'->$2::text
                        ELSE '{}'::jsonb
                    END,
                    '{}'::jsonb
                ) || jsonb_build_object(
                    'permissions',
                    COALESCE(
                        CASE
                            WHEN jsonb_typeof(system_settings.value->'owners'->$2::text->'permissions') = 'object'
                            THEN system_settings.value->'owners'->$2::text->'permissions'
                            ELSE '{}'::jsonb
                        END,
                        '{}'::jsonb
                    ) || $3::jsonb
                ),
                true
            ),
            updated_at = now()
        "#,
    )
    .bind(SettingsNamespace::ToolCatalog.as_str())
    .bind(owner_user_id)
    .bind(&patch_val)
    .execute(pool)
    .await?;
    Ok(())
}

/// Atomically persist a per-owner `ToolPermissionMode` override into `system_settings(namespace = 'tool_catalog')`
/// using a single PostgreSQL `INSERT ... ON CONFLICT DO UPDATE` with `jsonb_set` (zero lost updates under concurrency, `P2-1`).
pub async fn save_owner_tool_permission(
    pool: &PgPool,
    owner_user_id: &str,
    tool_id: &str,
    mode: ToolPermissionMode,
) -> ApiResult<()> {
    save_owner_tool_permissions(pool, owner_user_id, &[(tool_id.to_string(), mode)]).await
}

/// Atomically persist a plugin-wide `Allow` override (`<plugin_key>:* = "allow"`) for an owner
/// while clearing any earlier per-tool `"ask"` overrides under `<plugin_key>:` (explicit `"block"`
/// overrides are preserved so manually blocked tools remain blocked).
pub async fn save_owner_plugin_allow_all(
    pool: &PgPool,
    owner_user_id: &str,
    plugin_key: &str,
) -> ApiResult<()> {
    let wildcard_key = format!("{plugin_key}:*");
    let prefix = format!("{plugin_key}:");
    sqlx::query(
        r#"
        INSERT INTO system_settings (namespace, value, updated_at)
        VALUES (
            $1,
            jsonb_build_object(
                'owners',
                jsonb_build_object(
                    $2::text,
                    jsonb_build_object('permissions', jsonb_build_object($3::text, '"allow"'::jsonb))
                )
            ),
            now()
        )
        ON CONFLICT (namespace) DO UPDATE SET
            value = jsonb_set(
                CASE
                    WHEN jsonb_typeof(system_settings.value) = 'object'
                         AND jsonb_typeof(system_settings.value->'owners') = 'object'
                    THEN system_settings.value
                    ELSE jsonb_build_object('owners', '{}'::jsonb)
                END,
                ARRAY['owners', $2::text],
                COALESCE(
                    CASE
                        WHEN jsonb_typeof(system_settings.value->'owners'->$2::text) = 'object'
                        THEN system_settings.value->'owners'->$2::text
                        ELSE '{}'::jsonb
                    END,
                    '{}'::jsonb
                ) || jsonb_build_object(
                    'permissions',
                    COALESCE(
                        (
                            SELECT jsonb_object_agg(e.k, e.v)
                            FROM jsonb_each(
                                CASE
                                    WHEN jsonb_typeof(system_settings.value->'owners'->$2::text->'permissions') = 'object'
                                    THEN system_settings.value->'owners'->$2::text->'permissions'
                                    ELSE '{}'::jsonb
                                END
                            ) AS e(k, v)
                            WHERE NOT (starts_with(e.k, $4::text) AND e.v = '"ask"'::jsonb)
                        ),
                        '{}'::jsonb
                    ) || jsonb_build_object($3::text, '"allow"'::jsonb)
                ),
                true
            ),
            updated_at = now()
        "#,
    )
    .bind(SettingsNamespace::ToolCatalog.as_str())
    .bind(owner_user_id)
    .bind(&wildcard_key)
    .bind(&prefix)
    .execute(pool)
    .await?;
    Ok(())
}

/// Clear every per-owner tool approval and loading-mode override so all plugin tools
/// fall back to the smart defaults (read = allow, write = ask, loading = auto). The
/// collapse threshold is kept.
pub async fn reset_owner_tool_overrides(pool: &PgPool, owner_user_id: &str) -> ApiResult<()> {
    let (mut cfg, _) = load_owner_tool_catalog_state(pool, owner_user_id).await?;
    if !cfg.pin_overrides.is_empty() {
        cfg.pin_overrides.clear();
        save_owner_lazy_catalog_config(pool, owner_user_id, &cfg).await?;
    }
    sqlx::query(
        r#"
        UPDATE system_settings
        SET value = jsonb_set(value, ARRAY['owners', $2::text, 'permissions'], '{}'::jsonb, false),
            updated_at = now()
        WHERE namespace = $1
          AND jsonb_typeof(value->'owners'->$2::text->'permissions') = 'object'
        "#,
    )
    .bind(SettingsNamespace::ToolCatalog.as_str())
    .bind(owner_user_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Encrypted persisted managed-catalog platform credentials per owner (`system_settings('tool_catalog')`).
#[derive(Debug, Clone, Default)]
pub struct SavedManagedCatalogCreds {
    pub pipedream: Option<PipedreamConfig>,
    pub composio: Option<ComposioConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredPipedreamCreds {
    pub client_id: String,
    pub client_secret_enc: String,
    pub project_id: String,
    pub environment: String,
    #[serde(default)]
    pub api_base_url: Option<String>,
    #[serde(default)]
    pub remote_mcp_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredComposioCreds {
    pub mode: String,
    pub api_key_enc: String,
    #[serde(default)]
    pub mcp_url: Option<String>,
    #[serde(default)]
    pub api_base_url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredManagedCatalogBlock {
    #[serde(default)]
    pub pipedream: Option<StoredPipedreamCreds>,
    #[serde(default)]
    pub composio: Option<StoredComposioCreds>,
}

fn encrypt_string_b64(auth_secret: &[u8], plain: &str) -> ApiResult<String> {
    let bytes = encrypt_secret(auth_secret, plain.as_bytes())?;
    Ok(B64.encode(bytes))
}

fn decrypt_string_b64(auth_secret: &[u8], b64: &str) -> Option<String> {
    let raw = B64.decode(b64.trim()).ok()?;
    let plain = decrypt_secret(auth_secret, &raw).ok()?;
    String::from_utf8(plain).ok()
}

/// Load decrypted per-owner Pipedream & Composio platform credentials saved via UI.
pub async fn load_owner_managed_catalog_creds(
    pool: &PgPool,
    auth_secret: &[u8],
    owner_user_id: &str,
) -> ApiResult<SavedManagedCatalogCreds> {
    let setting = IdentityRepo::new(pool.clone())
        .get_setting(SettingsNamespace::ToolCatalog)
        .await?;
    let Some(root) = setting.map(|s| s.value) else {
        return Ok(SavedManagedCatalogCreds::default());
    };
    let Some(block) = root
        .get("owners")
        .and_then(|o| o.get(owner_user_id))
        .and_then(|o| o.get("managedCatalog"))
        .and_then(|v| serde_json::from_value::<StoredManagedCatalogBlock>(v.clone()).ok())
    else {
        return Ok(SavedManagedCatalogCreds::default());
    };

    let pipedream = block.pipedream.and_then(|p| {
        let client_secret = decrypt_string_b64(auth_secret, &p.client_secret_enc)?;
        if p.client_id.trim().is_empty()
            || client_secret.trim().is_empty()
            || p.project_id.trim().is_empty()
        {
            return None;
        }
        Some(PipedreamConfig {
            client_id: p.client_id,
            client_secret,
            project_id: p.project_id,
            environment: if p.environment.trim().is_empty() {
                "production".to_owned()
            } else {
                p.environment
            },
            api_base_url: p
                .api_base_url
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| PIPEDREAM_DEFAULT_API_BASE.to_owned()),
            remote_mcp_url: p
                .remote_mcp_url
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| PIPEDREAM_DEFAULT_MCP_URL.to_owned()),
        })
    });

    let composio = block.composio.and_then(|c| {
        let api_key = decrypt_string_b64(auth_secret, &c.api_key_enc)?;
        if api_key.trim().is_empty() {
            return None;
        }
        let mode = match c.mode.as_str() {
            "managed_catalog" => ComposioMode::ManagedCatalog,
            _ => ComposioMode::PersonalMcp,
        };
        Some(ComposioConfig {
            mode,
            api_key,
            mcp_url: c
                .mcp_url
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| COMPOSIO_PERSONAL_MCP_URL.to_owned()),
            api_base_url: c
                .api_base_url
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| COMPOSIO_DEFAULT_API_BASE.to_owned()),
        })
    });

    Ok(SavedManagedCatalogCreds {
        pipedream,
        composio,
    })
}

/// Atomically persist encrypted per-owner managed-catalog credentials into
/// `system_settings(namespace = 'tool_catalog')` (zero new tables, zero lost updates).
pub async fn save_owner_managed_catalog_creds(
    pool: &PgPool,
    auth_secret: &[u8],
    owner_user_id: &str,
    creds: &SavedManagedCatalogCreds,
) -> ApiResult<()> {
    let pipedream = match &creds.pipedream {
        Some(p) => Some(StoredPipedreamCreds {
            client_id: p.client_id.clone(),
            client_secret_enc: encrypt_string_b64(auth_secret, &p.client_secret)?,
            project_id: p.project_id.clone(),
            environment: p.environment.clone(),
            api_base_url: Some(p.api_base_url.clone()),
            remote_mcp_url: Some(p.remote_mcp_url.clone()),
        }),
        None => None,
    };
    let composio = match &creds.composio {
        Some(c) => Some(StoredComposioCreds {
            mode: match c.mode {
                ComposioMode::ManagedCatalog => "managed_catalog".to_owned(),
                ComposioMode::PersonalMcp => "personal_mcp".to_owned(),
            },
            api_key_enc: encrypt_string_b64(auth_secret, &c.api_key)?,
            mcp_url: Some(c.mcp_url.clone()),
            api_base_url: Some(c.api_base_url.clone()),
        }),
        None => None,
    };
    let block_val = serde_json::to_value(StoredManagedCatalogBlock {
        pipedream,
        composio,
    })
    .unwrap_or_else(|_| json!({}));

    sqlx::query(
        r#"
        INSERT INTO system_settings (namespace, value, updated_at)
        VALUES (
            $1,
            jsonb_build_object(
                'owners',
                jsonb_build_object($2::text, jsonb_build_object('managedCatalog', $3::jsonb))
            ),
            now()
        )
        ON CONFLICT (namespace) DO UPDATE SET
            value = jsonb_set(
                CASE
                    WHEN jsonb_typeof(system_settings.value) = 'object'
                         AND jsonb_typeof(system_settings.value->'owners') = 'object'
                    THEN system_settings.value
                    ELSE jsonb_build_object('owners', '{}'::jsonb)
                END,
                ARRAY['owners', $2::text],
                COALESCE(
                    CASE
                        WHEN jsonb_typeof(system_settings.value->'owners'->$2::text) = 'object'
                        THEN system_settings.value->'owners'->$2::text
                        ELSE '{}'::jsonb
                    END,
                    '{}'::jsonb
                ) || jsonb_build_object('managedCatalog', $3::jsonb),
                true
            ),
            updated_at = now()
        "#,
    )
    .bind(SettingsNamespace::ToolCatalog.as_str())
    .bind(owner_user_id)
    .bind(&block_val)
    .execute(pool)
    .await?;
    Ok(())
}

/// Unified dispatcher for `POST /api/plugins/custom-mcp` bridging Spec 010 (`rawJson` import)
/// and Spec 011 Enterprise Plugin Center (`{ name, url }` / `enterprise_custom_mcp_blocked`).
async fn dispatch_custom_mcp_post(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(payload): Json<Value>,
) -> ApiResult<Response> {
    if payload.get("rawJson").is_some() {
        let req: lifecycle::CustomMcpImportRequest = serde_json::from_value(payload)
            .map_err(|e| ApiError::bad_request("invalid_custom_mcp_request", e.to_string()))?;
        let resp = lifecycle::import_custom_mcp(State(state), Extension(auth), Json(req)).await?;
        Ok(resp.into_response())
    } else {
        crate::enterprise::plugin_routes::post_add_custom_mcp(
            State(state),
            Extension(auth),
            Json(payload),
        )
        .await
    }
}

/// Unified dispatcher for `DELETE /api/plugins/{key}` bridging Spec 010 cleanup
/// and Spec 011 Enterprise Plugin Center (`canUninstall = true`, always permitted).
async fn dispatch_uninstall_plugin(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(key): Path<String>,
) -> ApiResult<Json<Value>> {
    if state.config.is_enterprise() {
        crate::enterprise::plugin_routes::delete_uninstall_plugin(State(state), Path(key)).await
    } else {
        lifecycle::uninstall_plugin(State(state), Extension(auth), Path(key)).await
    }
}

/// Mount all Spec 010 routes under canonical `/api/*` (transparently aliased from `/api/v0/*`).
pub fn mount_plugin_routes(router: Router<AppState>) -> Router<AppState> {
    router
        // Catalog, installations, environment, export & custom MCP-JSON (`FP-071`)
        .route("/api/plugins", get(lifecycle::list_plugins))
        .route(
            "/api/plugins/schema",
            get(lifecycle::get_plugin_manifest_schema),
        )
        .route(
            "/api/plugin-management",
            get(lifecycle::get_plugin_management),
        )
        .route(
            "/api/plugins/dingtalk-workspace/runtime",
            get(dingtalk::get_dingtalk_workspace_runtime)
                .post(dingtalk::post_dingtalk_workspace_runtime),
        )
        .route(
            "/api/plugins/composer",
            get(lifecycle::get_plugins_composer),
        )
        .route("/api/plugins/install", post(lifecycle::install_plugin))
        .route("/api/plugins/sync", post(lifecycle::sync_plugins))
        .route(
            "/api/plugins/custom-mcp/preview",
            post(lifecycle::preview_custom_mcp),
        )
        .route("/api/plugins/custom-mcp", post(dispatch_custom_mcp_post))
        .route("/api/plugins/{key}", delete(dispatch_uninstall_plugin))
        .route("/api/plugins/{key}/update", post(lifecycle::update_plugin))
        .route(
            "/api/plugins/{key}/rollback",
            post(lifecycle::rollback_plugin),
        )
        .route(
            "/api/plugins/{key}/environment",
            put(lifecycle::update_plugin_environment),
        )
        .route(
            "/api/plugins/{key}/package",
            get(lifecycle::get_plugin_package),
        )
        .route(
            "/api/plugins/{key}/export",
            get(lifecycle::export_plugin_zip),
        )
        // Dedicated plugin drafts (`61 plugin_drafts`)
        .route(
            "/api/plugin-drafts/archive",
            post(lifecycle::create_draft_from_archive)
                .layer(DefaultBodyLimit::max(21 * 1024 * 1024)),
        )
        .route(
            "/api/plugin-drafts/import",
            post(lifecycle::create_draft_from_import),
        )
        .route(
            "/api/plugin-drafts/url",
            post(lifecycle::create_draft_from_url),
        )
        .route(
            "/api/plugin-drafts/{id}",
            put(lifecycle::update_draft).delete(lifecycle::delete_draft),
        )
        .route(
            "/api/plugin-drafts/{id}/install",
            post(lifecycle::install_draft),
        )
        .route(
            "/api/plugin-drafts/{id}/export",
            get(lifecycle::export_draft_zip),
        )
        // Plugin sources (`59 plugin_sources`)
        .route(
            "/api/plugin-sources",
            get(lifecycle::list_sources).post(lifecycle::create_source),
        )
        .route(
            "/api/plugin-sources/{id}",
            put(lifecycle::update_source).delete(lifecycle::delete_source),
        )
        .route(
            "/api/plugin-sources/{id}/refresh",
            post(lifecycle::refresh_source),
        )
        // Connections, configuration, multi-account, DSH pairing, messaging, notifications & invocations
        .route(
            "/api/plugin-connections/status",
            get(connections::batch_connection_status),
        )
        .route(
            "/api/plugin-connections/{id}/configuration",
            get(connections::get_connection_configuration)
                .put(connections::put_connection_configuration),
        )
        .route(
            "/api/plugin-connections/{id}/configure",
            post(connections::post_configure_connection),
        )
        .route(
            "/api/plugin-connections/{id}/connect",
            post(connections::connect_connection),
        )
        .route(
            "/api/plugin-connections/{id}/disconnect",
            post(connections::disconnect_connection),
        )
        .route(
            "/api/plugin-connections/{id}/restart",
            post(connections::restart_connection),
        )
        .route(
            "/api/plugin-connections/{id}/test",
            post(connections::test_connection),
        )
        .route(
            "/api/plugin-connections/{id}/accounts",
            post(connections::create_connection_account),
        )
        .route(
            "/api/plugin-connections/{id}/account",
            patch(connections::rename_connection_account)
                .delete(connections::delete_connection_account),
        )
        .route(
            "/api/plugin-connections/{id}/instructions",
            patch(connections::patch_connection_instructions),
        )
        .route(
            "/api/plugin-connections/{id}/invoke",
            post(connections::invoke_plugin_tool),
        )
        // Spec 017: Storage per-bot access control & owner browsing/import routes
        .route(
            "/api/plugin-connections/{id}/storage/bot-access",
            get(storage_routes::get_storage_bot_access).put(storage_routes::put_storage_bot_access),
        )
        .route(
            "/api/plugin-connections/{id}/storage/bot-access/{bot_id}",
            patch(storage_routes::patch_storage_bot_access),
        )
        .route(
            "/api/plugin-connections/{id}/storage/roots",
            get(storage_routes::list_storage_roots),
        )
        .route(
            "/api/plugin-connections/{id}/storage/entries",
            get(storage_routes::list_storage_entries),
        )
        .route(
            "/api/plugin-connections/{id}/storage/thumbnail",
            get(storage_routes::get_storage_thumbnail),
        )
        .route(
            "/api/plugin-connections/{id}/storage/import",
            post(storage_routes::import_storage_files),
        )
        .route(
            "/api/plugin-connections/{id}/dsh-pair",
            post(connections::post_dsh_pair),
        )
        .route(
            "/api/plugin-connections/{id}/messaging",
            get(connections::get_messaging_binding)
                .put(connections::put_messaging_binding)
                .delete(connections::delete_messaging_binding),
        )
        .route(
            "/api/plugin-connections/{id}/notifications",
            get(connections::get_notification_subscription)
                .put(connections::put_notification_subscription),
        )
        .route(
            "/api/plugin-connections/{id}/notifications/test",
            post(connections::test_notification_subscription),
        )
        // OAuth 2.1, manual-auth, CSP callback page, Device Link & two-stage File Transfers (`FP-073`)
        .route(
            "/api/plugin-connections/{id}/authenticate",
            post(oauth_and_device::start_oauth),
        )
        .route(
            "/api/plugin-connections/{id}/authenticate/callback",
            post(oauth_and_device::post_oauth_callback),
        )
        .route(
            "/api/plugin-connections/{id}/authenticate/manual",
            post(oauth_and_device::post_manual_auth),
        )
        .route(
            "/api/plugin-connections/{id}/manual-auth",
            post(oauth_and_device::post_manual_auth),
        )
        .route(
            "/api/plugin-connections/{id}/authenticate/cancel",
            post(oauth_and_device::cancel_oauth),
        )
        .route(
            "/api/plugin-oauth/callback",
            get(oauth_and_device::get_oauth_callback_page),
        )
        .route(
            "/api/plugin-connections/{id}/device-link/poll",
            post(oauth_and_device::poll_device_link),
        )
        .route(
            "/api/plugin-connections/{id}/device-link/cancel",
            post(oauth_and_device::cancel_device_link),
        )
        .route(
            "/api/plugin-connections/{id}/slack-chrome/discover",
            get(slack_chrome::discover_slack_chrome),
        )
        .route(
            "/api/plugin-connections/{id}/slack-chrome/connect",
            post(slack_chrome::connect_slack_chrome),
        )
        .route(
            "/api/plugin-connections/{id}/file-transfers/prepare",
            post(oauth_and_device::prepare_file_transfer),
        )
        .route(
            "/api/plugin-connections/{id}/file-transfers/execute",
            post(oauth_and_device::execute_file_transfer),
        )
        // External draft review cards & Bitwarden per-read approval gate (`FP-073`, `FP-074`)
        .route(
            "/api/external-drafts",
            post(drafts_and_bitwarden::create_external_draft),
        )
        .route(
            "/api/channel-messages/{mid}/external-draft",
            post(drafts_and_bitwarden::handle_external_draft_action),
        )
        .route(
            "/api/bitwarden/search",
            post(drafts_and_bitwarden::search_bitwarden_items),
        )
        .route(
            "/api/bitwarden/request-approval",
            post(drafts_and_bitwarden::request_bitwarden_approval),
        )
        .route(
            "/api/bitwarden/read",
            post(drafts_and_bitwarden::read_bitwarden_credential),
        )
        .route(
            "/api/credentials/status",
            get(drafts_and_bitwarden::get_credential_provider_status),
        )
        .route(
            "/api/credentials/search",
            post(drafts_and_bitwarden::search_credentials),
        )
        .route(
            "/api/credentials/request-approval",
            post(drafts_and_bitwarden::request_credential_approval),
        )
        .route(
            "/api/credentials/read",
            post(drafts_and_bitwarden::read_credential),
        )
        .route(
            "/api/credentials/routine-grants",
            get(drafts_and_bitwarden::list_routine_credential_grants),
        )
        .route(
            "/api/credentials/routine-grants/{id}",
            delete(drafts_and_bitwarden::revoke_routine_credential_grant),
        )
        .route(
            "/api/approvals/{id}/approve",
            post(drafts_and_bitwarden::approve_approval_request),
        )
        .route(
            "/api/approvals/{id}/deny",
            post(drafts_and_bitwarden::deny_approval_request),
        )
        // Signed plugin webhooks & Requirement 9 Platform Leverage (`FP-074`, `FP-075`)
        .route(
            "/api/plugin-webhooks/{connection_id}",
            post(webhooks_and_catalog::receive_plugin_webhook)
                .layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .route(
            "/api/plugins/online-directory",
            get(online_directory::get_online_directory),
        )
        .route(
            "/api/plugins/online-directory/app",
            get(online_directory::get_online_directory_app),
        )
        .route(
            "/api/plugins/online-directory/stats",
            get(online_stats::get_online_directory_stats),
        )
        .route(
            "/api/plugins/online-directory/install",
            post(online_directory::install_online_directory_app),
        )
        .route(
            "/api/plugins/openapi/import",
            post(webhooks_and_catalog::import_openapi_connector),
        )
        .route(
            "/api/plugins/managed-catalog/config",
            get(webhooks_and_catalog::get_managed_catalog_config)
                .put(webhooks_and_catalog::put_managed_catalog_config),
        )
        .route(
            "/api/plugins/managed-catalog/pipedream/apps",
            get(webhooks_and_catalog::list_pipedream_apps),
        )
        .route(
            "/api/plugins/managed-catalog/pipedream/connect-token",
            post(webhooks_and_catalog::create_pipedream_connect_token),
        )
        .route(
            "/api/plugins/managed-catalog/pipedream/connect",
            post(webhooks_and_catalog::connect_pipedream_app),
        )
        .route(
            "/api/plugins/managed-catalog/composio/apps",
            get(webhooks_and_catalog::list_composio_apps),
        )
        .route(
            "/api/plugins/managed-catalog/composio/initiate",
            post(webhooks_and_catalog::initiate_composio_connection),
        )
        .route(
            "/api/plugins/managed-catalog/composio/connect",
            post(webhooks_and_catalog::connect_composio_app),
        )
        .route(
            "/api/plugins/tool-catalog/view",
            get(webhooks_and_catalog::get_lazy_tool_catalog_view),
        )
        .route(
            "/api/plugins/tool-catalog/search",
            post(webhooks_and_catalog::search_lazy_tool_catalog),
        )
        .route(
            "/api/plugins/tool-catalog/load",
            post(webhooks_and_catalog::load_lazy_tool_catalog),
        )
        .route(
            "/api/plugins/tool-catalog/pin",
            put(webhooks_and_catalog::set_tool_pin_override),
        )
        .route(
            "/api/plugins/tool-catalog/pins",
            put(webhooks_and_catalog::set_tool_pin_overrides_batch),
        )
        .route(
            "/api/plugins/tool-catalog/permission",
            put(webhooks_and_catalog::set_tool_permission_override),
        )
        .route(
            "/api/plugins/tool-catalog/permissions",
            put(webhooks_and_catalog::set_tool_permission_overrides_batch),
        )
        .route(
            "/api/plugins/tool-catalog/reset",
            post(webhooks_and_catalog::reset_tool_catalog_overrides),
        )
        .route(
            "/api/plugins/tool-catalog/threshold",
            put(webhooks_and_catalog::set_tool_catalog_threshold),
        )
        .route(
            "/api/internal/dingtalk/exec",
            post(dingtalk::post_internal_dingtalk_exec),
        )
        .route(
            "/api/internal/secure-fill/resolve",
            post(drafts_and_bitwarden::post_internal_secure_fill_resolve),
        )
        .route(
            "/api/internal/secure-fill/purge",
            post(drafts_and_bitwarden::post_internal_secure_fill_purge),
        )
}
