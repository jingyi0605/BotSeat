//! Enterprise Plugin Center Hub policy service (`FP-082`):
//! - Personal mode zero-overhead bypass (`managed = false`, 0 Hub calls)
//! - Default-Deny + bounded TTL cache (`5s..60s`, default `30s`) + Single-Flight coalescing
//! - Fail-Closed on disconnect/timeout/5xx (evicts stale cache immediately)
//! - Uncached real-time `POST /api/v1/app-plugins/:pluginKey/install-check`
//! - Startup best-effort metadata-only `POST /api/v1/internal/app-plugins/catalog-sync`
//! - Pathway 3 private `.zip` SHA-256 download + path-traversal safe extraction
//! - Pathway 4 intranet HTTP-MCP `PluginDefinition` synthesis & JSON-RPC invocation.

pub mod enterprise_mcp;
pub mod private_package;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use botseat_core::enterprise::{
    EffectiveEnterprisePluginPolicy, EnterpriseMcpConfig, EnterprisePluginPolicyStatus,
    HubEffectivePluginItem, clamp_plugin_policy_ttl_ms, normalize_enterprise_plugin_key,
};
use botseat_core::{
    CoreError, ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE, EnterprisePluginPolicyHook,
    PluginPolicyAction, PluginPolicyRequest, SpaceType,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, broadcast};
use tracing::warn;

pub use enterprise_mcp::call_enterprise_mcp_jsonrpc;
pub use private_package::{
    InstalledPrivatePackage, download_and_verify_private_zip_package,
    extract_and_verify_private_zip_bytes, has_enterprise_stdio_config_override,
    is_verified_enterprise_custom_installation, verify_extracted_package_integrity,
};

#[derive(Debug, Clone)]
pub struct EnterprisePluginHubConfig {
    pub is_enterprise: bool,
    pub hub_url: Option<String>,
    pub enterprise_id: Option<String>,
    pub hub_instance_token: Option<String>,
    pub policy_ttl_ms: u64,
}

impl EnterprisePluginHubConfig {
    pub fn personal() -> Self {
        Self {
            is_enterprise: false,
            hub_url: None,
            enterprise_id: None,
            hub_instance_token: None,
            policy_ttl_ms: clamp_plugin_policy_ttl_ms(None),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinPluginCatalogItem {
    pub plugin_key: String,
    pub name: String,
    pub display_name_zh: String,
    pub description: String,
    pub description_zh: String,
    pub category: String,
    pub version: String,
    pub components: Vec<String>,
}

/// Metadata-only built-in catalog synced asynchronously to Hub on enterprise startup
/// (strictly zero executable scripts and zero secrets).
/// Derived directly from `crate::connectors::builtin_plugin_catalog()` excluding
/// `personal_mode_only` plugins (e.g. `t3-code`), yielding all 44 enterprise-eligible built-ins.
pub fn default_builtin_plugin_catalog() -> Vec<BuiltinPluginCatalogItem> {
    crate::connectors::builtin_plugin_catalog()
        .into_iter()
        .filter(|m| !m.personal_mode_only)
        .map(|m| {
            let category = crate::connectors::plugin_category(&m.key).to_owned();
            let components: Vec<String> = m
                .components
                .iter()
                .map(|c| match c {
                    crate::manifest::ComponentKind::Mcp => "mcp".to_owned(),
                    crate::manifest::ComponentKind::Skills => "skills".to_owned(),
                    crate::manifest::ComponentKind::Commands => "commands".to_owned(),
                    crate::manifest::ComponentKind::Agents => "agents".to_owned(),
                    crate::manifest::ComponentKind::Rules => "rules".to_owned(),
                    crate::manifest::ComponentKind::Hooks => "hooks".to_owned(),
                })
                .collect();
            BuiltinPluginCatalogItem {
                plugin_key: m.key,
                name: m.name.en.clone(),
                display_name_zh: m.name.zh_cn.unwrap_or(m.name.en),
                description: m.description.en.clone(),
                description_zh: m.description.zh_cn.unwrap_or(m.description.en),
                category,
                version: m.version,
                components,
            }
        })
        .collect()
}

/// Canonical single synthesizer converting a Hub-authorized `HubEffectivePluginItem`
/// (`enterprise_mcp`, `online_mcp`, `enterprise_custom`, `online_package`) into a standard
/// Spec 010 `PluginManifest` so desktop/mobile UI, ConnectionPanel, and tool execution share
/// one unified representation (Spec 014 H2/H3).
pub fn synthesize_enterprise_plugin_manifest(
    item: &HubEffectivePluginItem,
) -> Result<crate::manifest::PluginManifest, CoreError> {
    use crate::manifest::{
        ComponentKind, ConnectorAuth, ConnectorOAuthDef, ConnectorSetupDef, ConnectorTransport,
        OAuthRegistrationKind, PluginConnectorDef, PluginFieldDef, PluginLocalizedText,
        PluginManifest,
    };

    let plugin_key = normalize_enterprise_plugin_key(&item.plugin_key);
    if plugin_key.is_empty() {
        return Err(CoreError::validation(
            "invalid_request",
            "Hub plugin item is missing pluginKey",
        ));
    }

    let en_name = item
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&plugin_key)
        .to_owned();
    let zh_name = item
        .display_name_zh
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| Some(en_name.clone()));
    let zh_desc_raw = item
        .description_zh
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let en_desc = item
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| zh_desc_raw.clone())
        .unwrap_or_else(|| format!("Enterprise managed plugin: {en_name}"));
    let zh_desc = zh_desc_raw.or_else(|| Some(en_desc.clone()));
    let version = item
        .version
        .as_deref()
        .map(str::trim)
        .map(|s| s.trim_start_matches('v'))
        .filter(|s| semver::Version::parse(s).is_ok())
        .unwrap_or("1.0.0")
        .to_owned();

    let mut components: Vec<ComponentKind> =
        if matches!(item.source_origin.as_str(), "enterprise_mcp" | "online_mcp") {
            vec![ComponentKind::Mcp]
        } else {
            item.components
                .iter()
                .filter_map(|c| match c.trim().to_ascii_lowercase().as_str() {
                    "mcp" => Some(ComponentKind::Mcp),
                    "skill" | "skills" => Some(ComponentKind::Skills),
                    "command" | "commands" => Some(ComponentKind::Commands),
                    "agent" | "agents" => Some(ComponentKind::Agents),
                    "rule" | "rules" => Some(ComponentKind::Rules),
                    "hook" | "hooks" => Some(ComponentKind::Hooks),
                    _ => None,
                })
                .collect()
        };
    if components.is_empty() {
        components.push(ComponentKind::Mcp);
    }

    let connections = match item.source_origin.as_str() {
        "enterprise_mcp" | "online_mcp" => {
            let mcp = item.mcp_config.as_ref().ok_or_else(|| {
                CoreError::validation(
                    "invalid_request",
                    format!("Managed MCP plugin '{plugin_key}' is missing mcpConfig"),
                )
            })?;
            let endpoint = mcp.endpoint.trim();
            if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
                return Err(CoreError::validation(
                    "invalid_request",
                    "Managed MCP endpoint must use http:// or https://",
                ));
            }
            let is_shared = mcp.credential_mode == "enterprise_shared";
            let raw_auth = mcp.auth.trim().to_ascii_lowercase();
            let auth = if is_shared {
                ConnectorAuth::None
            } else {
                match raw_auth.as_str() {
                    "" | "none" => {
                        if mcp.setup_fields.iter().any(|f| f.required || f.secret) {
                            ConnectorAuth::Token
                        } else {
                            ConnectorAuth::None
                        }
                    }
                    "oauth" | "oauth2" => ConnectorAuth::Oauth,
                    _ => ConnectorAuth::Token,
                }
            };

            let oauth = if auth == ConnectorAuth::Oauth {
                let scope = (!mcp.oauth_scopes.is_empty()).then(|| mcp.oauth_scopes.join(" "));
                let registration = if mcp
                    .oauth_client_id
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    Some(OAuthRegistrationKind::Manual)
                } else {
                    Some(OAuthRegistrationKind::Dynamic)
                };
                Some(ConnectorOAuthDef {
                    registration,
                    client_type: Some("public".to_owned()),
                    token_endpoint_auth_method: Some("none".to_owned()),
                    supports_loopback_redirect: Some(true),
                    authorization_endpoint: None,
                    token_endpoint: None,
                    scope,
                })
            } else {
                None
            };

            let mut setup_fields: Vec<PluginFieldDef> = if is_shared {
                Vec::new()
            } else {
                mcp.setup_fields
                    .iter()
                    .map(|f| PluginFieldDef {
                        name: f.key.clone(),
                        label: Some(f.label.clone()),
                        required: f.required,
                        secret: f.secret,
                        default: f.default_value.as_ref().map(|v| Value::String(v.clone())),
                        environment: (f.target == "env").then(|| f.key.clone()),
                        format: None,
                        description: f.description.clone(),
                        placeholder: None,
                        header_name: f.header_name.clone(),
                        value_template: f.value_template.clone(),
                        i18n: BTreeMap::new(),
                    })
                    .collect()
            };

            if !is_shared && auth == ConnectorAuth::Token && setup_fields.is_empty() {
                setup_fields.push(PluginFieldDef {
                    name: "API_TOKEN".to_owned(),
                    label: Some("Access Token / API Key".to_owned()),
                    required: true,
                    secret: true,
                    default: None,
                    environment: None,
                    format: None,
                    description: mcp.setup_description.clone().or_else(|| {
                        Some("个人访问令牌（仅加密保存在您的实例，绝不上传至 Hub）".to_owned())
                    }),
                    placeholder: None,
                    header_name: Some("Authorization".to_owned()),
                    value_template: Some("Bearer {{value}}".to_owned()),
                    i18n: BTreeMap::new(),
                });
            }

            let instructions = match (
                mcp.setup_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                mcp.setup_description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                mcp.documentation_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
            ) {
                (None, None, None) => None,
                (t, d, u) => {
                    let mut parts = Vec::new();
                    if let Some(t) = t {
                        parts.push(t.to_owned());
                    }
                    if let Some(d) = d {
                        parts.push(d.to_owned());
                    }
                    if let Some(u) = u {
                        parts.push(format!("参考文档：{u}"));
                    }
                    Some(parts.join("\n"))
                }
            };

            let setup = if !setup_fields.is_empty() || instructions.is_some() {
                Some(ConnectorSetupDef {
                    fields: setup_fields,
                    instructions,
                    instructions_i18n: BTreeMap::new(),
                })
            } else {
                None
            };

            // Both `http` and `sse` map to `ConnectorTransport::Http` (`HttpMcpClient` auto-falls back to legacy SSE).
            vec![PluginConnectorDef {
                id: "enterprise-mcp".to_owned(),
                transport: ConnectorTransport::Http,
                auth,
                oauth,
                endpoint: Some(endpoint.to_owned()),
                headers: mcp.headers.clone(),
                command: None,
                args: Vec::new(),
                cwd: None,
                env: BTreeMap::new(),
                persistent_state: false,
                setup,
                tools: Vec::new(),
                events: None,
                drafts: None,
                notifications: None,
                messaging: None,
                device_link: None,
                work_tracking: None,
                storage: None,
            }]
        }
        _ => Vec::new(),
    };

    let author = match item.source_origin.as_str() {
        "online_mcp" | "online_package" => item
            .online_source
            .clone()
            .or_else(|| Some("Enterprise Online".to_owned())),
        "enterprise_mcp" | "enterprise_custom" => Some("Enterprise Hub".to_owned()),
        _ => None,
    };

    Ok(PluginManifest {
        schema_version: 1,
        key: plugin_key,
        version,
        name: PluginLocalizedText {
            en: en_name,
            zh_cn: zh_name,
        },
        description: PluginLocalizedText {
            en: en_desc,
            zh_cn: zh_desc,
        },
        components,
        icon_data_url: item.icon_url.clone(),
        personal_mode_only: false,
        author,
        connections,
        skills: Vec::new(),
        setup_fields: Vec::new(),
        upstream: None,
        runtime_assets: Vec::new(),
    })
}

#[derive(Debug, Clone)]
struct CachedPluginPolicy {
    policy: EffectiveEnterprisePluginPolicy,
    fetched_at: Instant,
}

type InflightPolicyMap = HashMap<String, broadcast::Sender<EffectiveEnterprisePluginPolicy>>;

/// Stateful enterprise plugin policy coordinator with TTL caching, Single-Flight coalescing,
/// fail-closed cache eviction on Hub failure, real-time install checks, and private package downloads.
#[derive(Clone)]
pub struct EnterprisePluginPolicyService {
    client: reqwest::Client,
    cache: Arc<std::sync::Mutex<HashMap<String, CachedPluginPolicy>>>,
    inflight: Arc<Mutex<InflightPolicyMap>>,
}

impl Default for EnterprisePluginPolicyService {
    fn default() -> Self {
        Self::new()
    }
}

impl EnterprisePluginPolicyService {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .expect("build EnterprisePluginPolicyService reqwest client");
        Self {
            client,
            cache: Arc::new(std::sync::Mutex::new(HashMap::new())),
            inflight: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Clear all cached policies synchronously (triggered immediately on
    /// `APP_PLUGIN_POLICY_CHANGED`, `TOOL_SUSPENDED`, or `MEMBER_REVOKED`).
    pub fn invalidate_all_sync(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.clear();
        }
    }

    /// Clear all cached policies (triggered immediately on `APP_PLUGIN_POLICY_CHANGED`,
    /// `TOOL_SUSPENDED`, or `MEMBER_REVOKED`).
    pub async fn invalidate_all(&self) {
        self.invalidate_all_sync();
    }

    pub async fn invalidate_member(&self, enterprise_id: &str, member_id: &str) {
        let key = format!("{enterprise_id}:{member_id}");
        if let Ok(mut guard) = self.cache.lock() {
            guard.remove(&key);
        }
    }

    /// Return a fresh (within TTL) cached policy if available without making a network call.
    pub fn get_cached_policy(
        &self,
        cfg: &EnterprisePluginHubConfig,
        member_id: &str,
    ) -> Option<EffectiveEnterprisePluginPolicy> {
        if !cfg.is_enterprise {
            return Some(EffectiveEnterprisePluginPolicy::personal_bypass());
        }
        let enterprise_id = cfg.enterprise_id.as_deref().unwrap_or("enterprise");
        let cache_key = format!("{enterprise_id}:{member_id}");
        let ttl = Duration::from_millis(clamp_plugin_policy_ttl_ms(Some(cfg.policy_ttl_ms)));
        let guard = self.cache.lock().ok()?;
        let entry = guard.get(&cache_key)?;
        if entry.fetched_at.elapsed() < ttl {
            Some(entry.policy.clone())
        } else {
            None
        }
    }

    /// Fetch effective plugin policy with Single-Flight coalescing and TTL caching.
    /// - Personal mode: zero Hub calls, returns `managed = false`.
    /// - Enterprise mode: on any Hub error/timeout/5xx, IMMEDIATELY evicts any stale cache entry
    ///   and returns `policyStatus = "unavailable"` (Fail-Closed).
    pub async fn get_effective_policy(
        &self,
        cfg: &EnterprisePluginHubConfig,
        member_id: &str,
        force_refresh: bool,
    ) -> EffectiveEnterprisePluginPolicy {
        if !cfg.is_enterprise {
            return EffectiveEnterprisePluginPolicy::personal_bypass();
        }
        let Some(hub_url) = cfg.hub_url.as_deref().filter(|s| !s.trim().is_empty()) else {
            return EffectiveEnterprisePluginPolicy::enterprise_unavailable();
        };
        let enterprise_id = cfg
            .enterprise_id
            .as_deref()
            .unwrap_or("enterprise")
            .to_owned();
        let cache_key = format!("{enterprise_id}:{member_id}");

        if !force_refresh && let Some(cached) = self.get_cached_policy(cfg, member_id) {
            return cached;
        }

        // Single-Flight coalescing for concurrent readers of the same `(enterprise_id, member_id)`
        let (is_leader, mut rx) = {
            let mut map = self.inflight.lock().await;
            if let Some(tx) = map.get(&cache_key) {
                (false, tx.subscribe())
            } else {
                let (tx, rx) = broadcast::channel(16);
                map.insert(cache_key.clone(), tx);
                (true, rx)
            }
        };

        if !is_leader {
            return match tokio::time::timeout(Duration::from_secs(6), rx.recv()).await {
                Ok(Ok(policy)) => policy,
                _ => EffectiveEnterprisePluginPolicy::enterprise_unavailable(),
            };
        }

        let fetched = self
            .fetch_policy_from_hub(
                hub_url,
                &enterprise_id,
                member_id,
                cfg.hub_instance_token.as_deref(),
            )
            .await;

        if let Ok(mut guard) = self.cache.lock() {
            if fetched.policy_status == EnterprisePluginPolicyStatus::Synced {
                guard.insert(
                    cache_key.clone(),
                    CachedPluginPolicy {
                        policy: fetched.clone(),
                        fetched_at: Instant::now(),
                    },
                );
            } else {
                // Fail-Closed: delete any stale cached allowlist immediately on failure!
                guard.remove(&cache_key);
            }
        }

        let sender = {
            let mut map = self.inflight.lock().await;
            map.remove(&cache_key)
        };
        if let Some(tx) = sender {
            let _ = tx.send(fetched.clone());
        }

        fetched
    }

    async fn fetch_policy_from_hub(
        &self,
        hub_url: &str,
        enterprise_id: &str,
        member_id: &str,
        instance_token: Option<&str>,
    ) -> EffectiveEnterprisePluginPolicy {
        let url = format!(
            "{}/api/v1/app-plugins/policy",
            hub_url.trim_end_matches('/')
        );
        let mut req = self
            .client
            .get(&url)
            .timeout(Duration::from_secs(5))
            .header("x-botseat-enterprise-id", enterprise_id)
            .header("x-botseat-member-id", member_id);
        if let Some(tok) = instance_token {
            req = req.header("x-hub-internal-token", tok);
        }

        let resp = match req.send().await {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                warn!(
                    status = %r.status(),
                    enterprise_id,
                    member_id,
                    "Enterprise plugin policy fetch failed; failing closed"
                );
                return EffectiveEnterprisePluginPolicy::enterprise_unavailable();
            }
            Err(err) => {
                warn!(
                    error = %err,
                    enterprise_id,
                    member_id,
                    "Enterprise plugin policy fetch unreachable; failing closed"
                );
                return EffectiveEnterprisePluginPolicy::enterprise_unavailable();
            }
        };

        let val: Value = match resp.json().await {
            Ok(v) => v,
            Err(_) => return EffectiveEnterprisePluginPolicy::enterprise_unavailable(),
        };

        parse_hub_policy_response(&val)
    }

    /// Best-effort startup sync of built-in plugin metadata to Hub (`POST /api/v1/internal/app-plugins/catalog-sync`).
    /// Never blocks startup; retries at most once on transient error.
    pub async fn sync_builtin_catalog(
        &self,
        cfg: &EnterprisePluginHubConfig,
        items: &[BuiltinPluginCatalogItem],
    ) -> Result<(), CoreError> {
        if !cfg.is_enterprise {
            return Ok(());
        }
        let Some(hub_url) = cfg.hub_url.as_deref().filter(|s| !s.trim().is_empty()) else {
            return Ok(());
        };
        let url = format!(
            "{}/api/v1/internal/app-plugins/catalog-sync",
            hub_url.trim_end_matches('/')
        );
        let body = json!({
            "enterpriseId": cfg.enterprise_id,
            "plugins": items,
        });

        for attempt in 0..2 {
            let mut req = self
                .client
                .post(&url)
                .timeout(Duration::from_secs(5))
                .json(&body);
            if let Some(tok) = cfg.hub_instance_token.as_deref() {
                req = req.header("x-hub-internal-token", tok);
            }
            if let Some(ent) = cfg.enterprise_id.as_deref() {
                req = req.header("x-botseat-enterprise-id", ent);
            }
            match req.send().await {
                Ok(resp) if resp.status().is_success() => return Ok(()),
                Ok(resp) if attempt == 0 => {
                    warn!(status = %resp.status(), "catalog-sync failed on attempt 1, retrying once");
                }
                Err(e) if attempt == 0 => {
                    warn!(error = %e, "catalog-sync unreachable on attempt 1, retrying once");
                }
                Ok(resp) => {
                    return Err(CoreError::unavailable(
                        "hub_unreachable",
                        format!("catalog-sync failed with HTTP {}", resp.status().as_u16()),
                    ));
                }
                Err(e) => {
                    return Err(CoreError::unavailable(
                        "hub_unreachable",
                        format!("catalog-sync failed: {e}"),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Uncached real-time install check against Hub (`POST /api/v1/app-plugins/:pluginKey/install-check`).
    /// Only allows installation when Hub explicitly returns `decision == "ALLOW"`.
    pub async fn install_check(
        &self,
        cfg: &EnterprisePluginHubConfig,
        member_id: &str,
        plugin_key: &str,
    ) -> Result<Option<HubEffectivePluginItem>, CoreError> {
        if !cfg.is_enterprise {
            return Ok(None);
        }
        let Some(hub_url) = cfg.hub_url.as_deref().filter(|s| !s.trim().is_empty()) else {
            return Err(CoreError::unavailable(
                "enterprise_plugin_policy_unavailable",
                "Enterprise Hub URL is not configured",
            ));
        };
        let enterprise_id = cfg.enterprise_id.as_deref().unwrap_or("enterprise");
        let norm_key = normalize_enterprise_plugin_key(plugin_key);

        let url = format!(
            "{}/api/v1/app-plugins/{}/install-check",
            hub_url.trim_end_matches('/'),
            norm_key
        );
        let mut req = self
            .client
            .post(&url)
            .timeout(Duration::from_secs(5))
            .header("x-botseat-enterprise-id", enterprise_id)
            .header("x-botseat-member-id", member_id)
            .json(&json!({
                "enterpriseId": enterprise_id,
                "memberId": member_id,
                "pluginKey": norm_key,
            }));
        if let Some(tok) = cfg.hub_instance_token.as_deref() {
            req = req.header("x-hub-internal-token", tok);
        }

        let resp = req.send().await.map_err(|_| {
            CoreError::unavailable(
                "enterprise_plugin_policy_unavailable",
                "Enterprise Hub install-check unreachable (fail-closed)",
            )
        })?;

        if resp.status().is_server_error() {
            return Err(CoreError::unavailable(
                "enterprise_plugin_policy_unavailable",
                "Enterprise Hub install-check returned 5xx (fail-closed)",
            ));
        }

        let val: Value = resp.json().await.map_err(|_| {
            CoreError::unavailable(
                "enterprise_plugin_policy_unavailable",
                "Malformed JSON from Hub install-check",
            )
        })?;

        let decision = val
            .get("decision")
            .and_then(Value::as_str)
            .unwrap_or("DENY")
            .to_ascii_uppercase();

        match decision.as_str() {
            "ALLOW" => {
                let item = val
                    .get("plugin")
                    .and_then(|p| serde_json::from_value::<HubEffectivePluginItem>(p.clone()).ok());
                Ok(item)
            }
            "DISABLED" => Err(CoreError::conflict(
                "enterprise_plugin_disabled",
                format!("Plugin '{plugin_key}' is disabled by enterprise Hub"),
            )),
            "UNAVAILABLE" => Err(CoreError::unavailable(
                "enterprise_plugin_policy_unavailable",
                "Enterprise plugin policy unavailable",
            )),
            _ => Err(CoreError::forbidden(
                "enterprise_plugin_not_authorized",
                format!("Plugin '{plugin_key}' is not authorized for installation"),
            )),
        }
    }

    /// Enforce runtime plugin tool invocation under Hub policy (returns `enterprise_plugin_revoked`
    /// when a previously installed plugin has been removed/disabled from the allowlist).
    pub async fn enforce_runtime_invocation(
        &self,
        cfg: &EnterprisePluginHubConfig,
        member_id: &str,
        plugin_key: &str,
        was_installed: bool,
    ) -> Result<Option<HubEffectivePluginItem>, CoreError> {
        if !cfg.is_enterprise {
            return Ok(None);
        }
        let policy = self.get_effective_policy(cfg, member_id, false).await;
        match policy.check_plugin_allowed(plugin_key) {
            Ok(item) => Ok(item.cloned()),
            Err(err)
                if was_installed
                    && matches!(
                        err.code(),
                        "enterprise_plugin_not_authorized" | "enterprise_plugin_disabled"
                    ) =>
            {
                Err(CoreError::forbidden(
                    "enterprise_plugin_revoked",
                    format!("Plugin '{plugin_key}' has been revoked by enterprise policy"),
                ))
            }
            Err(err) => Err(err),
        }
    }

    /// Download, SHA-256 verify, and safely extract a Pathway 3 / `online_package` enterprise `.zip` package.
    pub async fn download_private_package(
        &self,
        cfg: &EnterprisePluginHubConfig,
        member_id: &str,
        plugin_key: &str,
        download_path: &str,
        expected_sha256: &str,
        cache_root: &Path,
    ) -> Result<InstalledPrivatePackage, CoreError> {
        let Some(hub_url) = cfg.hub_url.as_deref().filter(|s| !s.trim().is_empty()) else {
            return Err(CoreError::unavailable(
                "enterprise_plugin_policy_unavailable",
                "Enterprise Hub URL not configured",
            ));
        };
        download_and_verify_private_zip_package(
            &self.client,
            hub_url,
            cfg.hub_instance_token.as_deref(),
            cfg.enterprise_id.as_deref(),
            Some(member_id),
            plugin_key,
            download_path,
            expected_sha256,
            cache_root,
        )
        .await
    }
}

/// Unified production `EnterprisePluginPolicyHook` delegating to Spec 011's
/// `EnterprisePluginPolicyService` so both HTTP `/invoke` and Worker `DbPluginToolBridge`
/// enforce the exact same real-time Hub allowlist & revocation state:
/// - Personal space: immediate `Ok(())` with zero Hub calls.
/// - Enterprise space: checks shared TTL cache first, fetches fresh Hub policy on cache miss
///   (safe in both multi-thread and current-thread Tokio runtimes), and fails closed with
///   `403 enterprise_plugin_not_authorized` when a plugin/action is unauthorized or revoked.
#[derive(Clone)]
pub struct HubEnterprisePluginPolicyHook {
    service: Arc<EnterprisePluginPolicyService>,
    hub_cfg: EnterprisePluginHubConfig,
}

impl HubEnterprisePluginPolicyHook {
    pub fn new(
        service: Arc<EnterprisePluginPolicyService>,
        hub_cfg: EnterprisePluginHubConfig,
    ) -> Self {
        Self { service, hub_cfg }
    }

    pub fn service(&self) -> &Arc<EnterprisePluginPolicyService> {
        &self.service
    }

    fn resolve_policy_sync(
        &self,
        enterprise_id_override: Option<&str>,
        member_id: &str,
    ) -> EffectiveEnterprisePluginPolicy {
        let mut cfg = self.hub_cfg.clone();
        cfg.is_enterprise = true;
        if let Some(eid) = enterprise_id_override.filter(|s| !s.trim().is_empty()) {
            cfg.enterprise_id = Some(eid.to_owned());
        }
        if let Some(cached) = self.service.get_cached_policy(&cfg, member_id) {
            return cached;
        }
        if cfg.hub_url.as_deref().is_none_or(|s| s.trim().is_empty()) {
            return EffectiveEnterprisePluginPolicy::enterprise_unavailable();
        }

        let svc = Arc::clone(&self.service);
        let member = member_id.to_owned();
        if let Ok(handle) = tokio::runtime::Handle::try_current()
            && handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
        {
            return tokio::task::block_in_place(move || {
                handle.block_on(async move { svc.get_effective_policy(&cfg, &member, false).await })
            });
        }

        std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return EffectiveEnterprisePluginPolicy::enterprise_unavailable();
            };
            rt.block_on(async move { svc.get_effective_policy(&cfg, &member, false).await })
        })
        .join()
        .unwrap_or_else(|_| EffectiveEnterprisePluginPolicy::enterprise_unavailable())
    }
}

impl EnterprisePluginPolicyHook for HubEnterprisePluginPolicyHook {
    fn authorize(&self, req: &PluginPolicyRequest) -> Result<(), CoreError> {
        if req.space_type == SpaceType::Personal {
            return Ok(());
        }

        // Spec 014 (H4): Cleanup actions (disconnect & uninstall) are ALWAYS permitted,
        // even when a plugin has been revoked or Hub is currently unreachable (`canUninstall = true`).
        if matches!(
            req.action,
            PluginPolicyAction::Disconnect | PluginPolicyAction::UninstallPlugin
        ) {
            return Ok(());
        }

        let policy = self.resolve_policy_sync(req.enterprise_id.as_deref(), &req.user_id);
        if !policy.managed {
            return Ok(());
        }
        if policy.policy_status != EnterprisePluginPolicyStatus::Synced {
            return Err(CoreError::unavailable(
                "enterprise_plugin_policy_unavailable",
                "Enterprise plugin policy is unavailable or unconfigured (fail-closed)",
            )
            .with_details(json!({
                "pluginKey": req.plugin_key,
                "enterpriseId": req.enterprise_id,
                "policyStatus": "unavailable",
            })));
        }

        match req.action {
            PluginPolicyAction::ImportCustomMcp | PluginPolicyAction::ImportOpenApi => {
                if !policy.allow_custom_mcp {
                    return Err(CoreError::forbidden(
                        "enterprise_custom_mcp_blocked",
                        "Custom MCP or OpenAPI connectors are blocked by enterprise policy",
                    ));
                }
            }
            PluginPolicyAction::ManageSource
            | PluginPolicyAction::ManageDraft
            | PluginPolicyAction::ManageManagedCatalog => {
                if !policy.allow_custom_plugin_sources {
                    return Err(CoreError::forbidden(
                        "enterprise_plugin_source_blocked",
                        "Online plugin directory, custom plugin sources, and managed catalogs are blocked by enterprise policy",
                    ));
                }
            }
            _ => {}
        }

        if let Some(plugin_key) = req.plugin_key.as_deref() {
            match policy.check_plugin_allowed(plugin_key) {
                Ok(_) => {}
                Err(_) => {
                    return Err(CoreError::forbidden(
                        ENTERPRISE_PLUGIN_NOT_AUTHORIZED_CODE,
                        format!("Plugin '{plugin_key}' is not authorized by enterprise policy"),
                    )
                    .with_details(json!({
                        "pluginKey": plugin_key,
                        "enterpriseId": req.enterprise_id,
                    })));
                }
            }
        }

        Ok(())
    }
}

fn parse_hub_policy_response(val: &Value) -> EffectiveEnterprisePluginPolicy {
    let policy_version = val.get("policyVersion").and_then(Value::as_i64);
    let allow_custom_mcp = val
        .get("allowCustomMcp")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let allow_custom_plugin_sources = val
        .get("allowCustomPluginSources")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut allowed_plugins = BTreeMap::new();
    let raw_items = val
        .get("allowedPlugins")
        .or_else(|| val.get("plugins"))
        .or_else(|| val.get("items"))
        .and_then(Value::as_array);

    if let Some(arr) = raw_items {
        for raw_item in arr {
            if let Ok(mut parsed) =
                serde_json::from_value::<HubEffectivePluginItem>(raw_item.clone())
            {
                let norm = normalize_enterprise_plugin_key(&parsed.plugin_key);
                if !norm.is_empty() {
                    parsed.plugin_key = norm.clone();
                    allowed_plugins.insert(norm, parsed);
                }
            } else if let Some(key) = raw_item
                .get("pluginKey")
                .or_else(|| raw_item.get("key"))
                .and_then(Value::as_str)
            {
                let norm = normalize_enterprise_plugin_key(key);
                if !norm.is_empty() {
                    let mcp_config = raw_item.get("mcpConfig").and_then(|m| {
                        serde_json::from_value::<EnterpriseMcpConfig>(m.clone()).ok()
                    });
                    allowed_plugins.insert(
                        norm.clone(),
                        HubEffectivePluginItem {
                            plugin_key: norm,
                            name: raw_item
                                .get("name")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            display_name_zh: raw_item
                                .get("displayNameZh")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            description: raw_item
                                .get("description")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            description_zh: raw_item
                                .get("descriptionZh")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            version: raw_item
                                .get("version")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            category: raw_item
                                .get("category")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            components: raw_item
                                .get("components")
                                .and_then(Value::as_array)
                                .map(|a| {
                                    a.iter()
                                        .filter_map(Value::as_str)
                                        .map(str::to_owned)
                                        .collect()
                                })
                                .unwrap_or_default(),
                            icon_url: raw_item
                                .get("iconUrl")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            online_source: raw_item
                                .get("onlineSource")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            online_app_id: raw_item
                                .get("onlineAppId")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            source_origin: raw_item
                                .get("sourceOrigin")
                                .and_then(Value::as_str)
                                .unwrap_or("builtin")
                                .to_owned(),
                            enabled: raw_item
                                .get("enabled")
                                .and_then(Value::as_bool)
                                .unwrap_or(true),
                            package_download_path: raw_item
                                .get("packageDownloadPath")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            package_sha256: raw_item
                                .get("packageSha256")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            mcp_config,
                        },
                    );
                }
            }
        }
    }

    EffectiveEnterprisePluginPolicy {
        managed: true,
        policy_status: EnterprisePluginPolicyStatus::Synced,
        policy_version,
        allow_custom_mcp,
        allow_custom_plugin_sources,
        allowed_plugins,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::routing::{get, post};
    use axum::{Json, Router};
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn single_flight_coalesces_concurrent_fetches_and_evicts_cache_on_disconnect() {
        let hits = Arc::new(AtomicUsize::new(0));
        let fail_mode = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let fail_clone = Arc::clone(&fail_mode);

        let app = Router::new()
            .route(
                "/api/v1/app-plugins/policy",
                get(move || {
                    let hits_c = Arc::clone(&hits_clone);
                    let fail_c = Arc::clone(&fail_clone);
                    async move {
                        hits_c.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        if fail_c.load(Ordering::SeqCst) == 1 {
                            return (
                                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({ "error": "down" })),
                            );
                        }
                        (
                            axum::http::StatusCode::OK,
                            Json(json!({
                                "policyVersion": 7,
                                "allowCustomMcp": false,
                                "allowCustomPluginSources": false,
                                "allowedPlugins": [{
                                    "pluginKey": "feishu",
                                    "sourceOrigin": "builtin",
                                    "enabled": true
                                }]
                            })),
                        )
                    }
                }),
            )
            .route(
                "/api/v1/app-plugins/{key}/install-check",
                post(
                    |axum::extract::Path(key): axum::extract::Path<String>| async move {
                        if key == "feishu" {
                            Json(json!({ "decision": "ALLOW" }))
                        } else {
                            Json(json!({ "decision": "DENY" }))
                        }
                    },
                ),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let svc = Arc::new(EnterprisePluginPolicyService::new());
        let cfg = EnterprisePluginHubConfig {
            is_enterprise: true,
            hub_url: Some(format!("http://{addr}")),
            enterprise_id: Some("ent-1".to_owned()),
            hub_instance_token: Some("tok".to_owned()),
            policy_ttl_ms: 30_000,
        };

        // 1. Personal bypass makes 0 requests
        let personal_pol = svc
            .get_effective_policy(&EnterprisePluginHubConfig::personal(), "u1", false)
            .await;
        assert!(!personal_pol.managed);
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // 2. Concurrent fetches coalesce via Single-Flight to 1 Hub call
        let mut handles = Vec::new();
        for _ in 0..8 {
            let s = Arc::clone(&svc);
            let c = cfg.clone();
            handles.push(tokio::spawn(async move {
                s.get_effective_policy(&c, "emp-1", false).await
            }));
        }
        for h in handles {
            let pol = h.await.unwrap();
            assert_eq!(pol.policy_status, EnterprisePluginPolicyStatus::Synced);
            assert!(pol.check_plugin_allowed("feishu").is_ok());
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // 3. Real-time install-check allows feishu, denies codex-host
        assert!(svc.install_check(&cfg, "emp-1", "feishu").await.is_ok());
        assert_eq!(
            svc.install_check(&cfg, "emp-1", "codex-host")
                .await
                .unwrap_err()
                .code(),
            "enterprise_plugin_not_authorized"
        );

        // 4. Hub outage on refresh immediately evicts cache and fails closed!
        fail_mode.store(1, Ordering::SeqCst);
        let outage = svc.get_effective_policy(&cfg, "emp-1", true).await;
        assert_eq!(
            outage.policy_status,
            EnterprisePluginPolicyStatus::Unavailable
        );
        assert_eq!(
            outage.check_plugin_allowed("feishu").unwrap_err().code(),
            "enterprise_plugin_policy_unavailable"
        );
    }
}
