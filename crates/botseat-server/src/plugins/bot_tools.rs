//! Bot-facing internal plugin marketplace tools (`GetPluginStats`, `SearchPlugins`,
//! `GetPlugin`, and `InstallPlugin`).
//!
//! Unifies BotSeat's built-in plugin catalog, enterprise Hub-governed plugins, configured
//! custom plugin sources, and online app directories (MCP Registry, ModelScope, GitHub
//! Community, Pipedream, Composio) into the internal tool surface so bots can inspect
//! marketplace statistics, search installable plugins in English or Chinese, read setup
//! metadata, and install plugins through the real lifecycle/online-directory pipelines.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::Json;
use axum::extract::{Extension, Query, State};
use botseat_core::PluginPolicyAction;
use botseat_core::enterprise::normalize_enterprise_plugin_key;
use botseat_core::enums::{
    PluginConnectionStatus, PluginInstallationStatus, SessionSource, SettingsNamespace,
    SpacePolicyState, SpaceType,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, NewEvent, PluginConnection, PluginInstallation};
use botseat_db::{EventLogRepo, IdentityRepo, Spec010PluginRepo};
use botseat_plugins::connectors::{
    PLUGIN_CATEGORIES, builtin_plugin_catalog, builtin_plugin_usage_tips, find_builtin_manifest,
    plugin_category,
};
use botseat_plugins::manifest::{
    ComponentKind, ConnectorAuth, PluginFieldDef, PluginLocalizedText, PluginManifest,
    sha256_hex_bytes,
};
use botseat_plugins::synthesize_enterprise_plugin_manifest;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::plugins::connection_visible_to;
use crate::plugins::lifecycle::{self, InstallPluginRequest};
use crate::plugins::managed_snapshot::{self, Vendor};
use crate::plugins::online_directory::{
    self, InstallOnlineAppRequest, OnlineDirectoryApp, OnlineDirectoryField, OnlineDirectoryQuery,
    online_mcp_plugin_key,
};
use crate::plugins::online_github;
use crate::plugins::online_modelscope;
use crate::plugins::webhooks_and_catalog::{
    resolve_effective_composio_config, resolve_effective_pipedream_config,
};
use crate::state::AppState;

const MCP_REGISTRY_FLOOR_COUNT: u64 = 100_000;
const STATS_REFRESH_TTL_SECS: i64 = 24 * 60 * 60;
const STATS_RETRY_COOLDOWN_SECS: i64 = 10 * 60;
const ONLINE_STATS_SOURCES: [&str; 5] = [
    "mcp_registry",
    "modelscope",
    "github_community",
    "pipedream",
    "composio",
];

/// Operator-only runtime environment keys that bots must never overwrite via `InstallPlugin`.
const OPERATOR_ONLY_FIELD_KEYS: &[&str] = &["SIGNAL_CLI_PATH", "JAVA_HOME"];

#[derive(Debug, Clone, Default)]
struct CachedOnlineStats {
    source_key: String,
    counts: BTreeMap<String, u64>,
    updated_at: Option<DateTime<Utc>>,
    attempted_at: Option<DateTime<Utc>>,
}

fn online_stats_cache() -> &'static Mutex<Option<CachedOnlineStats>> {
    static CACHE: OnceLock<Mutex<Option<CachedOnlineStats>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn online_stats_source_key() -> String {
    format!(
        "{}|{}|{}",
        online_modelscope::base_url(),
        online_github::api_base_url(),
        online_github::plugin_topic()
    )
}

fn bot_auth_context(state: &AppState, bot: &Bot) -> AuthContext {
    AuthContext {
        user_id: bot.owner_user_id.clone(),
        username: None,
        session_id: None,
        source: SessionSource::Local,
        is_owner: true,
        explicit_bearer: false,
        enterprise_id: state.config.space_env.enterprise_id.clone(),
        space_type: bot.space_type,
        policy_state: SpacePolicyState::Active,
        actor_ownership_epoch: Some(bot.ownership_epoch),
        client_type: None,
    }
}

fn is_ephemeral_test_env() -> bool {
    std::env::var("BOTSEAT_TEST_DB_EPHEMERAL").as_deref() == Ok("1")
}

fn env_non_empty(var: &str) -> bool {
    std::env::var(var)
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
}

fn modelscope_live_enabled() -> bool {
    !is_ephemeral_test_env() || env_non_empty("BOTSEAT_MODELSCOPE_API_URL")
}

fn mcp_registry_live_enabled() -> bool {
    !is_ephemeral_test_env() || env_non_empty("BOTSEAT_ONLINE_REGISTRY_URL")
}

fn should_query_live_online_upstreams() -> bool {
    !is_ephemeral_test_env()
        || env_non_empty("BOTSEAT_ONLINE_REGISTRY_URL")
        || env_non_empty("BOTSEAT_MODELSCOPE_API_URL")
        || env_non_empty("BOTSEAT_GITHUB_API_URL")
}

fn api_error_code(err: &ApiError) -> &str {
    match err {
        ApiError::Core(c) => c.code(),
        ApiError::Custom { code, .. } => code.as_str(),
        ApiError::RangeNotSatisfiable { .. } => "range_not_satisfiable",
    }
}

/// Resolve `plugin_id` from canonical or legacy aliases, rejecting conflicting spellings.
fn resolve_plugin_id_arg(args: &Value, tool_name: &str) -> ApiResult<String> {
    let mut values: Vec<String> = Vec::new();
    for key in ["plugin_id", "pluginId", "pluginKey", "id"] {
        if let Some(s) = args
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            values.push(s.to_owned());
        }
    }
    if values.is_empty() {
        return Err(ApiError::bad_request(
            "missing_plugin_id",
            format!("{tool_name} requires plugin_id"),
        ));
    }
    let unique: BTreeSet<&str> = values.iter().map(String::as_str).collect();
    if unique.len() > 1 {
        return Err(ApiError::bad_request(
            "ambiguous_plugin_arguments",
            "Pass the plugin's id once as plugin_id (from SearchPlugins).",
        ));
    }
    Ok(values.into_iter().next().unwrap_or_default())
}

fn connection_catalog_status(status: PluginConnectionStatus) -> &'static str {
    match status {
        PluginConnectionStatus::Ready => "ready",
        PluginConnectionStatus::NeedsAuth => "needsAuth",
        PluginConnectionStatus::Disconnected => "disconnected",
        PluginConnectionStatus::Error | PluginConnectionStatus::Revoked => "error",
    }
}

async fn load_bot_visible_connections(
    repo: &Spec010PluginRepo,
    bot: &Bot,
    auth: &AuthContext,
) -> ApiResult<Vec<PluginConnection>> {
    let granted_storage: BTreeSet<Uuid> = repo
        .list_storage_bot_grants_for_bot(bot.id)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|g| g.connection_id)
        .collect();
    let conns = repo.list_connections(None).await?;
    Ok(conns
        .into_iter()
        .filter(|c| {
            if !connection_visible_to(c, auth) {
                return false;
            }
            let is_storage = c.plugin_key == "storage"
                || c.config.get("kind").and_then(Value::as_str) == Some("storage");
            !is_storage || granted_storage.contains(&c.id)
        })
        .collect())
}

fn summarize_connection(c: &PluginConnection) -> Value {
    let tool_count = c
        .config
        .get("tool_snapshot")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let custom_instructions = c
        .config
        .get("instructions")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    json!({
        "id": c.id,
        "server_id": c.plugin_key,
        "pluginKey": c.plugin_key,
        "accountLabel": c.account_label,
        "status": connection_catalog_status(c.status),
        "dbStatus": c.status.as_str(),
        "toolCount": tool_count,
        "customInstructions": custom_instructions,
        "lastError": c.last_error,
        "updatedAt": c.updated_at,
    })
}

struct MarketplaceSnapshot {
    list_json: Value,
    cards: Vec<Value>,
    installed: Vec<PluginInstallation>,
    sources: Vec<botseat_core::models::PluginSource>,
    connections: Vec<PluginConnection>,
    online_allowed: bool,
    is_enterprise_managed: bool,
}

impl MarketplaceSnapshot {
    fn policy_unavailable(&self) -> bool {
        self.list_json.get("policyStatus").and_then(Value::as_str) == Some("unavailable")
    }

    fn card_for(&self, key: &str) -> Option<&Value> {
        self.cards
            .iter()
            .find(|c| c.get("key").and_then(Value::as_str) == Some(key))
    }

    fn is_revoked(&self, key: &str) -> bool {
        self.card_for(key)
            .and_then(|c| c.get("revokedByPolicy"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

/// Resolve an installed `plugin_key` from either an exact key or an online directory ID
/// (`modelscope:...`, `mcp-registry:...`, `github:...`, `pipedream:...`, `composio:...`).
fn resolve_installed_plugin_key(snap: &MarketplaceSnapshot, plugin_id: &str) -> Option<String> {
    if snap.installed.iter().any(|i| i.plugin_key == plugin_id) {
        return Some(plugin_id.to_owned());
    }
    if let Some(conn) = snap
        .connections
        .iter()
        .find(|c| c.config.get("onlineDirectoryId").and_then(Value::as_str) == Some(plugin_id))
    {
        return Some(conn.plugin_key.clone());
    }
    if plugin_id.starts_with("mcp-registry:") || plugin_id.starts_with("modelscope:") {
        let derived = online_mcp_plugin_key(plugin_id, plugin_id);
        if snap.installed.iter().any(|i| i.plugin_key == derived) {
            return Some(derived);
        }
    }
    if let Some(slug) = plugin_id.strip_prefix("pipedream:") {
        let dot_key = format!("pipedream.{}", slug.trim().to_ascii_lowercase());
        if snap.installed.iter().any(|i| i.plugin_key == dot_key) {
            return Some(dot_key);
        }
    }
    if let Some(slug) = plugin_id.strip_prefix("composio:") {
        let dot_key = format!("composio.{}", slug.trim().to_ascii_lowercase());
        if snap.installed.iter().any(|i| i.plugin_key == dot_key) {
            return Some(dot_key);
        }
    }
    None
}

async fn load_marketplace_snapshot(
    state: &AppState,
    bot: &Bot,
    auth: &AuthContext,
) -> ApiResult<MarketplaceSnapshot> {
    let Json(list_json) = Box::pin(lifecycle::list_plugins(
        State(state.clone()),
        Extension(auth.clone()),
    ))
    .await?;
    let cards = list_json
        .get("plugins")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let installed = repo.list_installations().await?;
    let sources = repo.list_sources().await?;
    let connections = load_bot_visible_connections(&repo, bot, auth).await?;

    let policy_allows_online = state
        .plugins
        .check_policy(auth, None, PluginPolicyAction::ManageSource)
        .is_ok();
    let list_allows_online = list_json
        .get("allowCustomPluginSources")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let online_allowed = policy_allows_online && list_allows_online;
    let is_enterprise_managed = list_json
        .get("managed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || bot.space_type == SpaceType::Enterprise;

    Ok(MarketplaceSnapshot {
        list_json,
        cards,
        installed,
        sources,
        connections,
        online_allowed,
        is_enterprise_managed,
    })
}

/// Load online marketplace statistics using an in-memory + PG17 cache (24h TTL, 10m retry
/// cooldown, `source_key` validated). Local `SearchPlugins` passes `allow_live_fetch = false`
/// so local searches never block on remote stats HTTP calls.
async fn load_online_stats_json(
    state: &AppState,
    online_allowed: bool,
    allow_live_fetch: bool,
) -> Value {
    if !online_allowed {
        return json!({
            "enabled": false,
            "total": 0,
            "capped": false,
            "sources": [],
            "updatedAt": null,
        });
    }

    let key = online_stats_source_key();
    let now = Utc::now();

    let mut cached = online_stats_cache()
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .filter(|s| s.source_key == key);

    if cached.is_none() {
        let mut from_db = CachedOnlineStats {
            source_key: key.clone(),
            ..CachedOnlineStats::default()
        };
        if let Ok(Some(setting)) = IdentityRepo::new(state.pool.clone())
            .get_setting(SettingsNamespace::OnlineDirectoryStats)
            .await
            && setting.value.get("sourceKey").and_then(Value::as_str) == Some(key.as_str())
        {
            if let Some(ts) = setting
                .value
                .get("updatedAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            {
                from_db.updated_at = Some(ts.with_timezone(&Utc));
            }
            if let Some(obj) = setting.value.get("counts").and_then(Value::as_object) {
                for (k, v) in obj {
                    if let Some(n) = v.as_u64() {
                        from_db.counts.insert(k.clone(), n);
                    }
                }
            }
        }
        if let Ok(mut guard) = online_stats_cache().lock() {
            *guard = Some(from_db.clone());
        }
        cached = Some(from_db);
    }

    let mut stats = cached.unwrap_or_else(|| CachedOnlineStats {
        source_key: key.clone(),
        ..CachedOnlineStats::default()
    });
    stats
        .counts
        .insert("mcp_registry".to_owned(), MCP_REGISTRY_FLOOR_COUNT);
    stats.counts.insert(
        "pipedream".to_owned(),
        managed_snapshot::count(Vendor::Pipedream) as u64,
    );
    stats.counts.insert(
        "composio".to_owned(),
        managed_snapshot::count(Vendor::Composio) as u64,
    );

    let complete = ONLINE_STATS_SOURCES
        .iter()
        .all(|s| stats.counts.contains_key(*s));
    let fresh = complete
        && stats
            .updated_at
            .is_some_and(|t| (now - t).num_seconds() < STATS_REFRESH_TTL_SECS);
    let cooldown_ok = stats
        .attempted_at
        .is_none_or(|t| (now - t).num_seconds() >= STATS_RETRY_COOLDOWN_SECS);

    if allow_live_fetch && !fresh && cooldown_ok {
        let need_ms = modelscope_live_enabled();
        let need_gh = online_github::is_enabled_for_runtime();
        if need_ms || need_gh {
            stats.attempted_at = Some(now);
            if let Ok(mut guard) = online_stats_cache().lock() {
                *guard = Some(stats.clone());
            }
            let (ms_res, gh_res) = tokio::join!(
                async {
                    if need_ms {
                        tokio::time::timeout(
                            Duration::from_secs(4),
                            online_modelscope::fetch_total(),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok)
                    } else {
                        None
                    }
                },
                async {
                    if need_gh {
                        tokio::time::timeout(Duration::from_secs(4), online_github::fetch_total())
                            .await
                            .ok()
                            .and_then(Result::ok)
                    } else {
                        None
                    }
                }
            );
            if let Some(n) = ms_res {
                stats.counts.insert("modelscope".to_owned(), n);
                stats.updated_at = Some(Utc::now());
            }
            if let Some(n) = gh_res {
                stats.counts.insert("github_community".to_owned(), n);
            } else if need_gh {
                stats
                    .counts
                    .entry("github_community".to_owned())
                    .or_insert(0);
            }
            if let Ok(mut guard) = online_stats_cache().lock() {
                *guard = Some(stats.clone());
            }
            if ms_res.is_some() || gh_res.is_some() {
                let persist_val = json!({
                    "sourceKey": stats.source_key,
                    "updatedAt": stats.updated_at,
                    "counts": stats.counts,
                });
                let _ = IdentityRepo::new(state.pool.clone())
                    .upsert_setting(SettingsNamespace::OnlineDirectoryStats, &persist_val)
                    .await;
            }
        }
    }

    let total: u64 = ONLINE_STATS_SOURCES
        .iter()
        .filter_map(|s| stats.counts.get(*s).copied())
        .sum();
    let sources: Vec<Value> = ONLINE_STATS_SOURCES
        .iter()
        .map(|s| {
            let count = stats.counts.get(*s).copied();
            let capped =
                *s == "mcp_registry" && count.is_some_and(|n| n >= MCP_REGISTRY_FLOOR_COUNT);
            json!({
                "source": s,
                "count": count,
                "capped": capped,
            })
        })
        .collect();

    json!({
        "enabled": true,
        "total": total,
        "capped": stats.counts.get("mcp_registry").is_some_and(|&n| n >= MCP_REGISTRY_FLOOR_COUNT),
        "sources": sources,
        "updatedAt": stats.updated_at,
    })
}

fn compute_stats_summary(snap: &MarketplaceSnapshot, online_stats: Value, bot: &Bot) -> Value {
    let builtin_keys: BTreeSet<String> = builtin_plugin_catalog()
        .into_iter()
        .map(|m| m.key)
        .collect();

    let mut catalog_total = 0usize;
    let mut builtin_catalog_total = 0usize;
    let mut catalog_installed = 0usize;
    let mut catalog_available = 0usize;
    let mut revoked_count = 0usize;
    let mut by_category: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();

    for card in &snap.cards {
        let revoked = card
            .get("revokedByPolicy")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if revoked {
            revoked_count += 1;
            continue;
        }
        let installed = card
            .get("installed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let third_party = card
            .get("thirdParty")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let locked = card
            .get("enterpriseLocked")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let cat = card
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("utilities")
            .to_owned();

        catalog_total += 1;
        if !third_party {
            builtin_catalog_total += 1;
        }
        if installed {
            catalog_installed += 1;
        } else if !locked {
            catalog_available += 1;
        }
        let entry = by_category.entry(cat).or_insert((0, 0, 0));
        entry.0 += 1;
        if installed {
            entry.1 += 1;
        } else if !locked {
            entry.2 += 1;
        }
    }

    let by_category_json: BTreeMap<String, Value> = by_category
        .into_iter()
        .map(|(cat, (total, installed, available))| {
            (
                cat,
                json!({
                    "total": total,
                    "installed": installed,
                    "available": available,
                }),
            )
        })
        .collect();

    let installed_builtin = snap
        .installed
        .iter()
        .filter(|i| builtin_keys.contains(&i.plugin_key))
        .count();
    let installed_third_party = snap.installed.len().saturating_sub(installed_builtin);

    let mut conn_ready = 0usize;
    let mut conn_needs_auth = 0usize;
    let mut conn_disconnected = 0usize;
    let mut conn_error = 0usize;
    let mut conn_revoked = 0usize;
    for conn in &snap.connections {
        match conn.status {
            PluginConnectionStatus::Ready => conn_ready += 1,
            PluginConnectionStatus::NeedsAuth => conn_needs_auth += 1,
            PluginConnectionStatus::Disconnected => conn_disconnected += 1,
            PluginConnectionStatus::Error => conn_error += 1,
            PluginConnectionStatus::Revoked => conn_revoked += 1,
        }
    }

    let mut cached_source_plugins: BTreeSet<String> = BTreeSet::new();
    let visible_source_count = if snap.online_allowed {
        for src in &snap.sources {
            if let Some(entries) = src.catalog_cache.get("plugins").and_then(Value::as_array) {
                for e in entries {
                    if let Some(pid) = e
                        .get("id")
                        .or_else(|| e.get("pluginKey"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        cached_source_plugins.insert(pid.to_owned());
                    }
                }
            }
        }
        snap.sources.len()
    } else {
        0
    };

    let mut out = json!({
        "spaceType": bot.space_type.as_str(),
        "marketplace": {
            "total": catalog_total,
            "builtinTotal": builtin_catalog_total,
            "installedFromCatalog": catalog_installed,
            "availableToInstall": catalog_available,
            "categories": PLUGIN_CATEGORIES,
            "byCategory": by_category_json,
        },
        "installed": {
            "total": snap.installed.len(),
            "builtin": installed_builtin,
            "thirdParty": installed_third_party,
            "revokedByPolicy": revoked_count,
            "connections": {
                "total": snap.connections.len(),
                "ready": conn_ready,
                "needsAuth": conn_needs_auth,
                "disconnected": conn_disconnected,
                "error": conn_error,
                "revoked": conn_revoked,
            },
        },
        "configuredSources": {
            "sourceCount": visible_source_count,
            "cachedPluginCount": cached_source_plugins.len(),
        },
        "onlineDirectory": online_stats,
    });

    if snap
        .list_json
        .get("managed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert(
            "enterprise".to_owned(),
            json!({
                "managed": true,
                "policyStatus": snap.list_json.get("policyStatus").cloned().unwrap_or(Value::Null),
                "policyVersion": snap.list_json.get("policyVersion").cloned().unwrap_or(Value::Null),
                "allowCustomMcp": snap.list_json.get("allowCustomMcp").and_then(Value::as_bool).unwrap_or(false),
                "allowCustomPluginSources": snap.list_json.get("allowCustomPluginSources").and_then(Value::as_bool).unwrap_or(false),
            }),
        );
    }

    out
}

/// `GetPluginStats` internal tool handler.
pub async fn get_plugin_stats(state: &AppState, bot: &Bot) -> ApiResult<Json<Value>> {
    let auth = bot_auth_context(state, bot);
    let snap = load_marketplace_snapshot(state, bot, &auth).await?;
    let online_stats = load_online_stats_json(state, snap.online_allowed, true).await;
    let stats = compute_stats_summary(&snap, online_stats, bot);
    let mut obj = stats.as_object().cloned().unwrap_or_default();
    obj.insert("ok".to_owned(), json!(true));
    Ok(Json(Value::Object(obj)))
}

#[derive(Debug, Clone)]
struct SearchCandidate {
    plugin_id: String,
    name_en: String,
    name_zh: Option<String>,
    description_en: String,
    description_zh: Option<String>,
    category: String,
    source: String,
    is_builtin: bool,
    skill_text: String,
    tips_text: String,
    payload: Value,
}

fn is_stop_token(tok: &str) -> bool {
    matches!(
        tok,
        "search"
            | "find"
            | "live"
            | "lookup"
            | "get"
            | "use"
            | "list"
            | "show"
            | "all"
            | "plugin"
            | "plugins"
            | "connector"
            | "connectors"
            | "install"
            | "installable"
            | "available"
            | "marketplace"
            | "插件"
            | "插件市场"
            | "市场"
            | "安装"
            | "可安装"
            | "可用"
            | "查看"
            | "搜索"
            | "查找"
            | "检索"
            | "所有"
            | "全部"
            | "连接器"
    )
}

/// Strip generic Chinese browse/action boilerplate phrases from a CJK run before bigramming
/// so queries like "可用插件" / "可以安装的插件" browse the catalog and "飞书插件" yields "飞书".
fn strip_cjk_boilerplate(run: &str) -> Vec<String> {
    let mut cleaned = run.to_owned();
    for phrase in [
        "可以安装的",
        "可以安装",
        "插件市场",
        "可安装",
        "连接器",
        "有哪些",
        "插件",
        "市场",
        "安装",
        "可用",
        "所有",
        "全部",
        "查看",
        "搜索",
        "查找",
        "检索",
        "列表",
        "目录",
        "的",
    ] {
        cleaned = cleaned.replace(phrase, " ");
    }
    cleaned
        .split_whitespace()
        .map(str::to_owned)
        .filter(|s| !s.is_empty())
        .collect()
}

/// Tokenize a bilingual (English + CJK) plugin query into normalized search tokens.
fn tokenize_bilingual_query(query: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut push_tok = |raw: String| {
        if !raw.is_empty() && seen.insert(raw.clone()) {
            tokens.push(raw);
        }
    };

    let lower = query.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_alphanumeric() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_alphanumeric() {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if word.len() >= 2 {
                push_tok(word);
            }
        } else if ('\u{4E00}'..='\u{9FFF}').contains(&c) {
            let start = i;
            while i < chars.len() && ('\u{4E00}'..='\u{9FFF}').contains(&chars[i]) {
                i += 1;
            }
            let full: String = chars[start..i].iter().collect();
            for segment in strip_cjk_boilerplate(&full) {
                let seg_chars: Vec<char> = segment.chars().collect();
                push_tok(segment);
                if seg_chars.len() >= 3 {
                    for w in seg_chars.windows(2) {
                        push_tok(w.iter().collect());
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    tokens
}

/// True when `query` is empty or consists exclusively of generic browse/action boilerplate
/// (e.g. `"可用插件"`, `"可以安装的插件"`, `"available plugins"`).
fn is_effective_browse_query(query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let tokens = tokenize_bilingual_query(trimmed);
    let subject_tokens: Vec<&String> = tokens.iter().filter(|t| !is_stop_token(t)).collect();
    let stripped_only_boilerplate = tokens.is_empty()
        && trimmed
            .chars()
            .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));
    stripped_only_boilerplate || (!tokens.is_empty() && subject_tokens.is_empty())
}

fn score_candidate_for_token(c: &SearchCandidate, token: &str) -> u32 {
    let pid = c.plugin_id.to_lowercase();
    let name_en = c.name_en.to_lowercase();
    let name_zh = c.name_zh.as_deref().unwrap_or("").to_lowercase();
    if pid == token || name_en == token || (!name_zh.is_empty() && name_zh == token) {
        return 10;
    }
    if pid.contains(token) || name_en.contains(token) || name_zh.contains(token) {
        return 6;
    }
    if c.skill_text.contains(token) {
        return 4;
    }
    if c.category.to_lowercase().contains(token) || c.source.to_lowercase().contains(token) {
        return 3;
    }
    if c.description_en.to_lowercase().contains(token)
        || c.description_zh
            .as_deref()
            .unwrap_or("")
            .to_lowercase()
            .contains(token)
        || c.tips_text.contains(token)
    {
        return 2;
    }
    0
}

fn rank_candidates(candidates: Vec<SearchCandidate>, query: &str) -> Vec<SearchCandidate> {
    if is_effective_browse_query(query) {
        let mut out = candidates;
        out.sort_by(|a, b| {
            b.is_builtin
                .cmp(&a.is_builtin)
                .then_with(|| a.name_en.to_lowercase().cmp(&b.name_en.to_lowercase()))
                .then_with(|| a.plugin_id.cmp(&b.plugin_id))
        });
        return out;
    }

    let trimmed = query.trim();
    let tokens = tokenize_bilingual_query(trimmed);
    let subject_tokens: Vec<String> = tokens
        .iter()
        .filter(|t| !is_stop_token(t))
        .cloned()
        .collect();
    let ql = trimmed.to_lowercase();
    let effective_tokens: Vec<String> = if tokens.is_empty() {
        vec![ql.clone()]
    } else {
        tokens
    };
    let effective_subjects: Vec<String> = if subject_tokens.is_empty() {
        effective_tokens.clone()
    } else {
        subject_tokens
    };

    let mut scored: Vec<(u32, SearchCandidate)> = candidates
        .into_iter()
        .filter_map(|c| {
            let mut score: u32 = effective_tokens
                .iter()
                .map(|t| score_candidate_for_token(&c, t))
                .sum();
            let has_subject_hit = effective_subjects
                .iter()
                .any(|t| score_candidate_for_token(&c, t) > 0);
            if score == 0 || !has_subject_hit {
                if score_candidate_for_token(&c, &ql) > 0 {
                    score = score_candidate_for_token(&c, &ql);
                } else {
                    return None;
                }
            }
            if c.is_builtin {
                score = score.saturating_add(1);
            }
            Some((score, c))
        })
        .collect();

    scored.sort_by(|(sa, a), (sb, b)| {
        sb.cmp(sa)
            .then_with(|| b.is_builtin.cmp(&a.is_builtin))
            .then_with(|| a.name_en.to_lowercase().cmp(&b.name_en.to_lowercase()))
            .then_with(|| a.plugin_id.cmp(&b.plugin_id))
    });
    scored.into_iter().map(|(_, c)| c).collect()
}

fn localized_en_zh(val: Option<&Value>, fallback: &str) -> (String, Option<String>) {
    let Some(v) = val else {
        return (fallback.to_owned(), None);
    };
    if let Some(s) = v.as_str() {
        return (s.to_owned(), None);
    }
    let en = v
        .get("en")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(fallback)
        .to_owned();
    let zh = v
        .get("zhCn")
        .or_else(|| v.get("zh_cn"))
        .or_else(|| v.get("zh-CN"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    (en, zh)
}

fn is_online_source_filter(source: &str) -> bool {
    matches!(
        source,
        "online" | "mcp_registry" | "modelscope" | "github_community" | "pipedream" | "composio"
    )
}

/// `SearchPlugins` internal tool handler.
pub async fn search_plugins(
    state: &AppState,
    bot: &Bot,
    arguments: &Value,
) -> ApiResult<Json<Value>> {
    let auth = bot_auth_context(state, bot);
    let query = arguments
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let browse_query = is_effective_browse_query(query);
    let category_filter = arguments
        .get("category")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);
    let source_filter = arguments
        .get("source")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .unwrap_or_else(|| "all".to_owned());
    let installed_only = arguments
        .get("installed_only")
        .or_else(|| arguments.get("installedOnly"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || source_filter == "installed";
    let include_online = arguments
        .get("include_online")
        .or_else(|| arguments.get("includeOnline"))
        .and_then(Value::as_bool)
        .unwrap_or_else(|| !browse_query || is_online_source_filter(&source_filter));
    let limit = arguments
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(50)
        .clamp(1, 100);

    let snap = load_marketplace_snapshot(state, bot, &auth).await?;
    // Never block SearchPlugins on live remote stats HTTP calls; read cached + deterministic counts only.
    let online_stats = load_online_stats_json(state, snap.online_allowed, false).await;
    let stats_summary = compute_stats_summary(&snap, online_stats, bot);

    let builtin_manifests: BTreeMap<String, PluginManifest> = builtin_plugin_catalog()
        .into_iter()
        .map(|m| (m.key.clone(), m))
        .collect();
    let installed_map: BTreeMap<&str, &PluginInstallation> = snap
        .installed
        .iter()
        .map(|i| (i.plugin_key.as_str(), i))
        .collect();

    let mut local_candidates: Vec<SearchCandidate> = Vec::new();
    let mut online_candidates: Vec<SearchCandidate> = Vec::new();
    let mut seen_ids: BTreeSet<String> = BTreeSet::new();

    let include_local = !is_online_source_filter(&source_filter);
    if include_local {
        // 1. Built-in / Enterprise-authorized / Installed marketplace cards from `lifecycle::list_plugins`
        for card in &snap.cards {
            let Some(pid) = card.get("key").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if pid.is_empty() {
                continue;
            }
            let revoked = card
                .get("revokedByPolicy")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            // Always record `pid` in `seen_ids` before skipping revoked cards so Step 2 never
            // resurrects a revoked enterprise plugin as an active "installed" entry.
            seen_ids.insert(pid.to_owned());
            if revoked && !installed_only {
                continue;
            }
            let installed = card
                .get("installed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let third_party = card
                .get("thirdParty")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_builtin = !third_party && builtin_manifests.contains_key(pid);

            if installed_only && !installed {
                continue;
            }
            if source_filter == "builtin" && !is_builtin {
                continue;
            }
            let cat = card
                .get("category")
                .and_then(Value::as_str)
                .unwrap_or("utilities")
                .to_owned();
            if let Some(ref want_cat) = category_filter
                && cat.to_lowercase() != *want_cat
            {
                continue;
            }

            let (name_en, name_zh) = localized_en_zh(card.get("name"), pid);
            let (desc_en, desc_zh) = localized_en_zh(card.get("description"), "");

            let manifest_opt = builtin_manifests.get(pid).cloned().or_else(|| {
                installed_map
                    .get(pid)
                    .and_then(|i| serde_json::from_value::<PluginManifest>(i.manifest.clone()).ok())
            });
            let skills_json: Vec<Value> = manifest_opt
                .as_ref()
                .map(|m| {
                    m.skills
                        .iter()
                        .map(|s| {
                            json!({
                                "slug": s.slug,
                                "name": s.name,
                                "description": s.description,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let skill_text = manifest_opt
                .as_ref()
                .map(|m| {
                    m.skills
                        .iter()
                        .map(|s| {
                            format!(
                                "{} {} {}",
                                s.slug,
                                s.name,
                                s.description.as_deref().unwrap_or("")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_lowercase()
                })
                .unwrap_or_default();
            let tips_text = builtin_plugin_usage_tips(pid)
                .into_iter()
                .map(|t| {
                    format!(
                        "{} {} {} {}",
                        t.title.en,
                        t.title.zh_cn.as_deref().unwrap_or(""),
                        t.prompt.en,
                        t.prompt.zh_cn.as_deref().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();

            let card_source = if is_builtin {
                "builtin".to_owned()
            } else {
                card.get("sourceOrigin")
                    .or_else(|| card.get("source"))
                    .and_then(Value::as_str)
                    .unwrap_or("installed")
                    .to_owned()
            };
            let connector_count = manifest_opt
                .as_ref()
                .map(|m| m.connections.len())
                .unwrap_or_else(|| {
                    card.get("connectionCount")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as usize
                });

            local_candidates.push(SearchCandidate {
                plugin_id: pid.to_owned(),
                name_en: name_en.clone(),
                name_zh: name_zh.clone(),
                description_en: desc_en.clone(),
                description_zh: desc_zh.clone(),
                category: cat.clone(),
                source: card_source.clone(),
                is_builtin,
                skill_text,
                tips_text,
                payload: json!({
                    "plugin_id": pid,
                    "key": pid,
                    "name": name_en,
                    "nameZh": name_zh,
                    "description": desc_en,
                    "descriptionZh": desc_zh,
                    "version": card.get("version").cloned().unwrap_or_else(|| json!("1.0.0")),
                    "category": cat,
                    "featured": card.get("featured").and_then(Value::as_bool).unwrap_or(false),
                    "authKind": card.get("authKind").cloned().unwrap_or_else(|| json!("none")),
                    "components": card.get("components").cloned().unwrap_or_else(|| json!([])),
                    "connectorCount": connector_count,
                    "toolCount": card.get("toolCount").cloned().unwrap_or_else(|| json!(0)),
                    "skillCount": skills_json.len(),
                    "skills": skills_json,
                    "installed": installed,
                    "revokedByPolicy": revoked,
                    "connectionStatus": card.get("connectionStatus").cloned().unwrap_or(Value::Null),
                    "connected": card.get("connected").and_then(Value::as_bool).unwrap_or(false),
                    "hasStorage": card.get("hasStorage").and_then(Value::as_bool).unwrap_or(false),
                    "source": card_source,
                }),
            });
        }

        // 2. Installed plugins whose manifest was not a full `PluginManifest` (e.g. legacy custom records)
        for inst in &snap.installed {
            if seen_ids.contains(&inst.plugin_key) || source_filter == "builtin" {
                continue;
            }
            if category_filter.is_some() {
                continue;
            }
            let (name_en, name_zh) = localized_en_zh(inst.manifest.get("name"), &inst.plugin_key);
            let (desc_en, desc_zh) = localized_en_zh(inst.manifest.get("description"), "");
            seen_ids.insert(inst.plugin_key.clone());
            local_candidates.push(SearchCandidate {
                plugin_id: inst.plugin_key.clone(),
                name_en: name_en.clone(),
                name_zh: name_zh.clone(),
                description_en: desc_en.clone(),
                description_zh: desc_zh.clone(),
                category: "custom".to_owned(),
                source: "installed".to_owned(),
                is_builtin: false,
                skill_text: String::new(),
                tips_text: String::new(),
                payload: json!({
                    "plugin_id": inst.plugin_key,
                    "key": inst.plugin_key,
                    "name": name_en,
                    "nameZh": name_zh,
                    "description": desc_en,
                    "descriptionZh": desc_zh,
                    "version": inst.version,
                    "category": "custom",
                    "installed": true,
                    "status": inst.status.as_str(),
                    "source": "installed",
                }),
            });
        }

        // 3. Configured custom plugin sources (`plugin_sources.catalog_cache`) — gated on `online_allowed`
        if snap.online_allowed
            && !installed_only
            && source_filter != "builtin"
            && category_filter.is_none()
        {
            for src in &snap.sources {
                if let Some(entries) = src.catalog_cache.get("plugins").and_then(Value::as_array) {
                    for entry in entries {
                        let pid = entry
                            .get("id")
                            .or_else(|| entry.get("pluginKey"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or("");
                        if pid.is_empty() || !seen_ids.insert(pid.to_owned()) {
                            continue;
                        }
                        let (name_en, name_zh) = localized_en_zh(entry.get("name"), pid);
                        let (desc_en, desc_zh) = localized_en_zh(entry.get("description"), "");
                        local_candidates.push(SearchCandidate {
                            plugin_id: pid.to_owned(),
                            name_en: name_en.clone(),
                            name_zh: name_zh.clone(),
                            description_en: desc_en.clone(),
                            description_zh: desc_zh.clone(),
                            category: "custom".to_owned(),
                            source: src.name.clone(),
                            is_builtin: false,
                            skill_text: String::new(),
                            tips_text: String::new(),
                            payload: json!({
                                "plugin_id": pid,
                                "key": pid,
                                "name": name_en,
                                "nameZh": name_zh,
                                "description": desc_en,
                                "descriptionZh": desc_zh,
                                "category": "custom",
                                "installed": false,
                                "source": src.name,
                            }),
                        });
                    }
                }
            }
        }
    }

    // 4. Online marketplace directories (MCP Registry, ModelScope, GitHub Community, Pipedream, Composio)
    let mut online_searched = false;
    let mut online_sources_queried: Vec<String> = Vec::new();
    let mut online_failed_sources: Vec<String> = Vec::new();
    let want_online =
        include_online && !installed_only && category_filter.is_none() && snap.online_allowed;

    if want_online {
        online_searched = true;
        let query_opt = (!browse_query).then(|| query.to_owned());
        let online_limit = limit.min(30);

        match source_filter.as_str() {
            "modelscope" => {
                if modelscope_live_enabled() {
                    match tokio::time::timeout(
                        Duration::from_secs(10),
                        online_modelscope::fetch_list(query_opt.as_deref(), 1, online_limit),
                    )
                    .await
                    {
                        Ok(Ok(page)) => {
                            online_sources_queried.push("modelscope".to_owned());
                            for mut app in page.items {
                                app.installed =
                                    resolve_installed_plugin_key(&snap, &app.id).is_some();
                                if seen_ids.insert(app.id.clone()) {
                                    online_candidates.push(online_app_to_candidate(app));
                                }
                            }
                        }
                        Ok(Err(err)) => {
                            online_failed_sources
                                .push(format!("modelscope:{}", api_error_code(&err)));
                        }
                        Err(_) => {
                            online_failed_sources.push("modelscope:timeout".to_owned());
                        }
                    }
                }
            }
            "github_community" => {
                if online_github::is_enabled_for_runtime() {
                    match tokio::time::timeout(
                        Duration::from_secs(10),
                        online_github::fetch_list(query_opt.as_deref(), 1, online_limit),
                    )
                    .await
                    {
                        Ok(Ok(page)) => {
                            online_sources_queried.push("github_community".to_owned());
                            for mut app in page.items {
                                app.installed =
                                    resolve_installed_plugin_key(&snap, &app.id).is_some();
                                if seen_ids.insert(app.id.clone()) {
                                    online_candidates.push(online_app_to_candidate(app));
                                }
                            }
                        }
                        Ok(Err(err)) => {
                            online_failed_sources
                                .push(format!("github_community:{}", api_error_code(&err)));
                        }
                        Err(_) => {
                            online_failed_sources.push("github_community:timeout".to_owned());
                        }
                    }
                }
            }
            "all" | "online" | "mcp_registry" => {
                if should_query_live_online_upstreams()
                    && (source_filter != "mcp_registry" || mcp_registry_live_enabled())
                {
                    let dir_res = tokio::time::timeout(
                        Duration::from_secs(10),
                        Box::pin(online_directory::get_online_directory(
                            State(state.clone()),
                            Extension(auth.clone()),
                            Query(OnlineDirectoryQuery {
                                q: query_opt.clone(),
                                cursor: None,
                                limit: Some(online_limit),
                                source: None,
                            }),
                        )),
                    )
                    .await;

                    match dir_res {
                        Ok(Ok(Json(dir_body))) => {
                            let filter_single = source_filter == "mcp_registry";
                            if let Some(arr) = dir_body.get("sources").and_then(Value::as_array) {
                                for s in arr.iter().filter_map(Value::as_str) {
                                    if filter_single && s != "mcp_registry" {
                                        continue;
                                    }
                                    if !online_sources_queried.iter().any(|x| x == s) {
                                        online_sources_queried.push(s.to_owned());
                                    }
                                }
                            }
                            if let Some(arr) =
                                dir_body.get("failedSources").and_then(Value::as_array)
                            {
                                for s in arr.iter().filter_map(Value::as_str) {
                                    if filter_single && s != "mcp_registry" {
                                        continue;
                                    }
                                    online_failed_sources.push(s.to_owned());
                                }
                            }
                            if let Some(items) = dir_body.get("items").and_then(Value::as_array) {
                                for item in items {
                                    let Ok(mut app) =
                                        serde_json::from_value::<OnlineDirectoryApp>(item.clone())
                                    else {
                                        continue;
                                    };
                                    if filter_single && app.source != "mcp_registry" {
                                        continue;
                                    }
                                    app.installed = app.installed
                                        || resolve_installed_plugin_key(&snap, &app.id).is_some();
                                    if seen_ids.insert(app.id.clone()) {
                                        online_candidates.push(online_app_to_candidate(app));
                                    }
                                }
                            }
                        }
                        Ok(Err(err)) => {
                            online_failed_sources
                                .push(format!("online_directory:{}", api_error_code(&err)));
                        }
                        Err(_) => {
                            online_failed_sources.push("online_directory:timeout".to_owned());
                        }
                    }
                }
            }
            _ => {}
        }

        // Embedded offline Pipedream / Composio snapshot hits (works offline & in tests).
        // Empty/browse query uses `managed_snapshot::list`; keyword query uses `managed_snapshot::search`.
        let want_pipedream_snapshot =
            matches!(source_filter.as_str(), "all" | "online" | "pipedream")
                && (!browse_query || source_filter == "pipedream");
        let want_composio_snapshot =
            matches!(source_filter.as_str(), "all" | "online" | "composio")
                && (!browse_query || source_filter == "composio");

        for (enabled, vendor, label) in [
            (want_pipedream_snapshot, Vendor::Pipedream, "pipedream"),
            (want_composio_snapshot, Vendor::Composio, "composio"),
        ] {
            if !enabled {
                continue;
            }
            let hits = if browse_query {
                managed_snapshot::list(vendor, 12)
            } else {
                managed_snapshot::search(vendor, query, 12)
            };
            if !hits.is_empty() && !online_sources_queried.iter().any(|s| s == label) {
                online_sources_queried.push(label.to_owned());
            }
            for (slug, name) in hits {
                let pid = format!("{label}:{slug}");
                if !seen_ids.insert(pid.clone()) {
                    continue;
                }
                let installed = resolve_installed_plugin_key(&snap, &pid).is_some();
                online_candidates.push(managed_snapshot_candidate(vendor, slug, name, installed));
            }
        }
    }

    // Rank local/builtin plugins first, then score all online candidates (live + snapshot)
    // together by relevance so exact live matches are not crowded out by snapshot entries.
    let mut ranked = rank_candidates(local_candidates, query);
    if !online_candidates.is_empty() {
        let mut online_ranked = rank_candidates(online_candidates.clone(), query);
        let mut included: BTreeSet<String> =
            online_ranked.iter().map(|c| c.plugin_id.clone()).collect();
        // Preserve upstream-matched live online items whose title/description uses synonyms
        for c in online_candidates {
            if matches!(
                c.source.as_str(),
                "mcp_registry" | "modelscope" | "github_community"
            ) && included.insert(c.plugin_id.clone())
            {
                online_ranked.push(c);
            }
        }
        ranked.extend(online_ranked);
    }

    let total_matched = ranked.len();
    let truncated = total_matched > limit;
    let plugins_out: Vec<Value> = ranked.into_iter().take(limit).map(|c| c.payload).collect();
    let connections_out: Vec<Value> = snap.connections.iter().map(summarize_connection).collect();

    Ok(Json(json!({
        "ok": true,
        "query": query,
        "sourceFilter": source_filter,
        "categoryFilter": category_filter,
        "plugins": plugins_out,
        "total": plugins_out.len(),
        "totalMatched": total_matched,
        "truncated": truncated,
        "connections": connections_out,
        "stats": stats_summary,
        "onlineSearched": online_searched,
        "onlineSources": online_sources_queried,
        "onlineFailedSources": online_failed_sources,
    })))
}

fn online_app_to_candidate(app: OnlineDirectoryApp) -> SearchCandidate {
    let payload = json!({
        "plugin_id": app.id,
        "key": app.id,
        "name": app.title,
        "nameZh": app.title_zh,
        "description": app.description,
        "descriptionZh": app.description_zh,
        "version": app.version,
        "category": "online",
        "source": app.source,
        "installKind": app.install_kind,
        "requiresLocalConfirm": app.requires_local_confirm,
        "needsDetail": app.needs_detail,
        "installed": app.installed,
        "websiteUrl": app.website_url,
        "repositoryUrl": app.repository_url,
        "setupFieldCount": app.fields.len(),
    });
    SearchCandidate {
        plugin_id: app.id,
        name_en: app.title,
        name_zh: app.title_zh,
        description_en: app.description,
        description_zh: app.description_zh,
        category: "online".to_owned(),
        source: app.source,
        is_builtin: false,
        skill_text: String::new(),
        tips_text: String::new(),
        payload,
    }
}

fn managed_snapshot_candidate(
    vendor: Vendor,
    slug: String,
    name: String,
    installed: bool,
) -> SearchCandidate {
    let (prefix, source, kind, label) = match vendor {
        Vendor::Pipedream => ("pipedream", "pipedream", "pipedream_oauth", "Pipedream"),
        Vendor::Composio => ("composio", "composio", "composio_oauth", "Composio"),
    };
    let pid = format!("{prefix}:{slug}");
    let desc_en = format!("{label} managed connector for {name}");
    let desc_zh = format!("通过 {label} 托管连接器接入 {name}。");
    let payload = json!({
        "plugin_id": pid,
        "key": pid,
        "name": name,
        "nameZh": Value::Null,
        "description": desc_en,
        "descriptionZh": desc_zh,
        "version": "1.0.0",
        "category": "online",
        "source": source,
        "installKind": kind,
        "appSlug": slug,
        "installed": installed,
        "needsDetail": false,
    });
    SearchCandidate {
        plugin_id: pid,
        name_en: name,
        name_zh: None,
        description_en: desc_en,
        description_zh: Some(desc_zh),
        category: "online".to_owned(),
        source: source.to_owned(),
        is_builtin: false,
        skill_text: String::new(),
        tips_text: String::new(),
        payload,
    }
}

fn collect_manifest_setup_fields(manifest: &PluginManifest) -> Vec<Value> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut push_field = |f: &PluginFieldDef| {
        if !seen.insert(f.name.clone()) {
            return;
        }
        out.push(json!({
            "key": f.name,
            "label": f.label.clone().unwrap_or_else(|| f.name.clone()),
            "description": f.description,
            "required": f.required,
            "secret": f.secret,
            "defaultValue": if f.secret { Value::Null } else { f.default.clone().unwrap_or(Value::Null) },
        }));
    };
    for f in &manifest.setup_fields {
        push_field(f);
    }
    for conn in &manifest.connections {
        if let Some(ref setup) = conn.setup {
            for f in &setup.fields {
                push_field(f);
            }
        }
    }
    out
}

fn manifest_auth_kind(m: &PluginManifest) -> &'static str {
    if m.connections.iter().any(|c| c.device_link.is_some()) {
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
    }
}

fn manifest_detail_json(m: &PluginManifest, source: &str) -> Value {
    let setup_fields = collect_manifest_setup_fields(m);
    let tips = builtin_plugin_usage_tips(&m.key);
    json!({
        "plugin_id": m.key,
        "key": m.key,
        "version": m.version,
        "name": m.name.en,
        "nameZh": m.name.zh_cn,
        "description": m.description.en,
        "descriptionZh": m.description.zh_cn,
        "author": m.author,
        "category": plugin_category(&m.key),
        "source": source,
        "authKind": manifest_auth_kind(m),
        "components": m.components,
        "connectorCount": m.connections.len(),
        "skills": m.skills.iter().map(|s| json!({
            "slug": s.slug,
            "name": s.name,
            "description": s.description,
        })).collect::<Vec<_>>(),
        "setupFields": setup_fields,
        "usageTips": tips,
        "connectors": m.connections.iter().map(|c| json!({
            "id": c.id,
            "transport": c.transport,
            "auth": c.auth,
            "declaredTools": c.tools.iter().filter(|t| !t.host_only).map(|t| &t.name).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

fn online_fields_json(fields: &[OnlineDirectoryField]) -> Vec<Value> {
    fields
        .iter()
        .map(|f| {
            json!({
                "key": f.key,
                "label": f.label,
                "description": f.description,
                "target": f.target,
                "headerName": f.header_name,
                "required": f.required,
                "secret": f.secret,
                "defaultValue": if f.secret { Value::Null } else { json!(f.default_value) },
            })
        })
        .collect()
}

/// Resolve an online directory app detail by its `plugin_id` prefix, with ephemeral-test guards
/// and bounded HTTP timeouts.
async fn resolve_online_app_detail(
    state: &AppState,
    auth: &AuthContext,
    plugin_id: &str,
) -> ApiResult<Option<OnlineDirectoryApp>> {
    if let Some(raw_id) = plugin_id.strip_prefix("modelscope:") {
        if !modelscope_live_enabled() {
            return Ok(None);
        }
        let app = tokio::time::timeout(
            Duration::from_secs(10),
            online_modelscope::fetch_detail(raw_id),
        )
        .await
        .map_err(|_| {
            ApiError::unavailable(
                "modelscope_timeout",
                "Timed out fetching ModelScope plugin detail",
            )
        })??;
        return Ok(Some(app));
    }
    if let Some(raw_repo) = plugin_id.strip_prefix("github:") {
        if !online_github::is_enabled_for_runtime() {
            return Ok(None);
        }
        let app = tokio::time::timeout(
            Duration::from_secs(10),
            online_github::fetch_detail(raw_repo),
        )
        .await
        .map_err(|_| {
            ApiError::unavailable(
                "github_marketplace_timeout",
                "Timed out fetching GitHub community plugin detail",
            )
        })??;
        return Ok(Some(app));
    }
    if let Some(raw_name) = plugin_id.strip_prefix("mcp-registry:") {
        if !mcp_registry_live_enabled() {
            return Ok(None);
        }
        let tail = raw_name.rsplit('/').next().unwrap_or(raw_name);
        let search_terms: Vec<&str> = if tail == raw_name {
            vec![raw_name]
        } else {
            vec![raw_name, tail]
        };
        for term in search_terms {
            let res = tokio::time::timeout(
                Duration::from_secs(10),
                Box::pin(online_directory::get_online_directory(
                    State(state.clone()),
                    Extension(auth.clone()),
                    Query(OnlineDirectoryQuery {
                        q: Some(term.to_owned()),
                        cursor: None,
                        limit: Some(30),
                        source: None,
                    }),
                )),
            )
            .await;
            if let Ok(Ok(Json(dir_body))) = res
                && let Some(items) = dir_body.get("items").and_then(Value::as_array)
            {
                for item in items {
                    if item.get("id").and_then(Value::as_str) == Some(plugin_id)
                        && let Ok(app) = serde_json::from_value::<OnlineDirectoryApp>(item.clone())
                    {
                        return Ok(Some(app));
                    }
                }
            }
        }
        return Ok(None);
    }
    if let Some(slug) = plugin_id.strip_prefix("pipedream:") {
        let hits = managed_snapshot::search(Vendor::Pipedream, slug, 20);
        if let Some((found_slug, name)) =
            hits.into_iter().find(|(s, _)| s.eq_ignore_ascii_case(slug))
        {
            return Ok(Some(OnlineDirectoryApp {
                id: format!("pipedream:{found_slug}"),
                source: "pipedream".to_owned(),
                title: name.clone(),
                title_zh: None,
                description: format!("Connect {name} through your Pipedream account"),
                description_zh: Some(format!("通过 Pipedream 账号接入 {name} 的常用工具与操作。")),
                version: "1.0.0".to_owned(),
                icon_url: None,
                website_url: Some(format!(
                    "https://pipedream.com/apps/{}",
                    found_slug.replace('_', "-")
                )),
                repository_url: None,
                install_kind: "pipedream_oauth".to_owned(),
                endpoint_url: None,
                package_command: None,
                package_args: Vec::new(),
                package_url: None,
                requires_local_confirm: false,
                app_slug: Some(found_slug),
                fields: Vec::new(),
                installed: false,
                needs_detail: false,
            }));
        }
        return Ok(None);
    }
    if let Some(slug) = plugin_id.strip_prefix("composio:") {
        let hits = managed_snapshot::search(Vendor::Composio, slug, 20);
        if let Some((found_slug, name)) =
            hits.into_iter().find(|(s, _)| s.eq_ignore_ascii_case(slug))
        {
            return Ok(Some(OnlineDirectoryApp {
                id: format!("composio:{found_slug}"),
                source: "composio".to_owned(),
                title: name.clone(),
                title_zh: None,
                description: format!("Connect {name} through your Composio account"),
                description_zh: Some(format!("通过 Composio 账号接入 {name} 的常用工具与操作。")),
                version: "1.0.0".to_owned(),
                icon_url: None,
                website_url: Some("https://app.composio.dev".to_owned()),
                repository_url: None,
                install_kind: "composio_oauth".to_owned(),
                endpoint_url: None,
                package_command: None,
                package_args: Vec::new(),
                package_url: None,
                requires_local_confirm: false,
                app_slug: Some(found_slug),
                fields: Vec::new(),
                installed: false,
                needs_detail: false,
            }));
        }
        return Ok(None);
    }
    Ok(None)
}

/// Synthesize a full `PluginManifest` for an uninstalled Enterprise Hub-authorized plugin
/// (`enterprise_mcp` / `online_mcp`) so `GetPlugin` exposes real `setupFields` and connectors.
async fn resolve_enterprise_policy_manifest(
    state: &AppState,
    auth: &AuthContext,
    plugin_id: &str,
) -> Option<PluginManifest> {
    let mut eff_cfg = state.config.plugin_hub_config();
    eff_cfg.is_enterprise = true;
    if let Some(ref eid) = auth.enterprise_id {
        eff_cfg.enterprise_id = Some(eid.clone());
    }
    let policy = state
        .enterprise
        .plugin_policy
        .get_effective_policy(&eff_cfg, &auth.user_id, false)
        .await;
    let norm = normalize_enterprise_plugin_key(plugin_id);
    let item = policy.allowed_plugins.get(&norm)?;
    synthesize_enterprise_plugin_manifest(item).ok()
}

/// `GetPlugin` internal tool handler.
pub async fn get_plugin(state: &AppState, bot: &Bot, arguments: &Value) -> ApiResult<Json<Value>> {
    let plugin_id = resolve_plugin_id_arg(arguments, "GetPlugin")?;
    let auth = bot_auth_context(state, bot);
    let snap = load_marketplace_snapshot(state, bot, &auth).await?;
    let repo = Spec010PluginRepo::new(state.pool.clone());

    // 1. Installed plugin (resolving exact `plugin_key` OR online directory `plugin_id`)
    if let Some(installed_key) = resolve_installed_plugin_key(&snap, &plugin_id)
        && let Some(inst) = repo.get_installation(&installed_key).await?
    {
        let own_connections: Vec<Value> = snap
            .connections
            .iter()
            .filter(|c| c.plugin_key == installed_key)
            .map(summarize_connection)
            .collect();
        let builtin = find_builtin_manifest(&installed_key);
        let parsed = builtin
            .clone()
            .or_else(|| serde_json::from_value::<PluginManifest>(inst.manifest.clone()).ok());
        let source = if builtin.is_some() {
            "builtin"
        } else {
            "installed"
        };
        let plugin_meta = parsed
            .as_ref()
            .map(|m| manifest_detail_json(m, source))
            .unwrap_or_else(|| {
                let (name_en, name_zh) =
                    localized_en_zh(inst.manifest.get("name"), &inst.plugin_key);
                let (desc_en, desc_zh) = localized_en_zh(inst.manifest.get("description"), "");
                json!({
                    "plugin_id": inst.plugin_key,
                    "key": inst.plugin_key,
                    "version": inst.version,
                    "name": name_en,
                    "nameZh": name_zh,
                    "description": desc_en,
                    "descriptionZh": desc_zh,
                    "source": source,
                    "setupFields": [],
                })
            });
        let setup_fields = plugin_meta
            .get("setupFields")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let manifest_out = parsed
            .as_ref()
            .and_then(|m| serde_json::to_value(m).ok())
            .unwrap_or(inst.manifest);
        let revoked_by_policy = snap.is_revoked(&installed_key);

        return Ok(Json(json!({
            "ok": true,
            "installed": true,
            "plugin_id": plugin_id,
            "pluginKey": inst.plugin_key,
            "version": inst.version,
            "status": inst.status.as_str(),
            "revokedByPolicy": revoked_by_policy,
            "enterpriseManaged": snap.is_enterprise_managed,
            "plugin": plugin_meta,
            "setupFields": setup_fields,
            "manifest": manifest_out,
            "connections": own_connections,
        })));
    }

    // 2. Visible catalog plugin (built-in or Enterprise Hub-authorized)
    if let Some(card) = snap.card_for(&plugin_id) {
        if let Some(builtin) = find_builtin_manifest(&plugin_id) {
            let plugin_meta = manifest_detail_json(&builtin, "builtin");
            let setup_fields = plugin_meta
                .get("setupFields")
                .cloned()
                .unwrap_or_else(|| json!([]));
            return Ok(Json(json!({
                "ok": true,
                "installed": false,
                "plugin_id": builtin.key,
                "pluginKey": builtin.key,
                "version": builtin.version,
                "source": "builtin",
                "plugin": plugin_meta,
                "setupFields": setup_fields,
                "manifest": serde_json::to_value(&builtin).unwrap_or_else(|_| json!({})),
                "connections": [],
            })));
        }

        let source = card
            .get("sourceOrigin")
            .or_else(|| card.get("source"))
            .and_then(Value::as_str)
            .unwrap_or("enterprise");
        if snap.is_enterprise_managed
            && let Some(synth) = resolve_enterprise_policy_manifest(state, &auth, &plugin_id).await
        {
            let plugin_meta = manifest_detail_json(&synth, source);
            let setup_fields = plugin_meta
                .get("setupFields")
                .cloned()
                .unwrap_or_else(|| json!([]));
            return Ok(Json(json!({
                "ok": true,
                "installed": false,
                "plugin_id": plugin_id,
                "pluginKey": synth.key,
                "version": synth.version,
                "source": source,
                "enterpriseManaged": true,
                "plugin": plugin_meta,
                "setupFields": setup_fields,
                "manifest": serde_json::to_value(&synth).unwrap_or_else(|_| card.clone()),
                "connections": [],
            })));
        }

        let (name_en, name_zh) = localized_en_zh(card.get("name"), &plugin_id);
        let (desc_en, desc_zh) = localized_en_zh(card.get("description"), "");
        return Ok(Json(json!({
            "ok": true,
            "installed": false,
            "plugin_id": plugin_id,
            "pluginKey": plugin_id,
            "version": card.get("version").cloned().unwrap_or_else(|| json!("1.0.0")),
            "source": source,
            "enterpriseManaged": snap.is_enterprise_managed,
            "plugin": {
                "plugin_id": plugin_id,
                "key": plugin_id,
                "name": name_en,
                "nameZh": name_zh,
                "description": desc_en,
                "descriptionZh": desc_zh,
                "category": card.get("category").cloned().unwrap_or_else(|| json!("utilities")),
                "authKind": card.get("authKind").cloned().unwrap_or_else(|| json!("none")),
                "source": source,
                "enterpriseManaged": snap.is_enterprise_managed,
            },
            "setupFields": [],
            "manifest": card,
            "connections": [],
        })));
    }

    // Enterprise mode: if it's a real built-in plugin that was NOT authorized by Hub, report clearly.
    if snap.is_enterprise_managed && find_builtin_manifest(&plugin_id).is_some() {
        if snap.policy_unavailable() {
            return Err(ApiError::unavailable(
                "enterprise_plugin_policy_unavailable",
                "Enterprise Hub plugin policy is currently unavailable; please retry shortly.",
            ));
        }
        return Err(ApiError::forbidden(
            "enterprise_plugin_not_authorized",
            format!("Plugin '{plugin_id}' is not authorized by the enterprise Hub policy."),
        ));
    }

    // 3. Configured custom plugin sources — gated on `online_allowed`
    if snap.online_allowed {
        for src in &snap.sources {
            if let Some(entries) = src.catalog_cache.get("plugins").and_then(Value::as_array)
                && let Some(entry) = entries.iter().find(|e| {
                    e.get("id")
                        .or_else(|| e.get("pluginKey"))
                        .and_then(Value::as_str)
                        == Some(plugin_id.as_str())
                })
            {
                return Ok(Json(json!({
                    "ok": true,
                    "installed": false,
                    "plugin_id": plugin_id,
                    "source": src.name,
                    "plugin": entry,
                    "setupFields": entry.get("setupFields").cloned().unwrap_or_else(|| json!([])),
                    "manifest": entry,
                    "connections": [],
                })));
            }
        }
    }

    // 4. Online directory plugin (`modelscope:...`, `github:...`, `mcp-registry:...`, `pipedream:...`, `composio:...`)
    if snap.online_allowed
        && let Some(app) = resolve_online_app_detail(state, &auth, &plugin_id).await?
    {
        let fields_json = online_fields_json(&app.fields);
        let platform_configured = match app.source.as_str() {
            "pipedream" => resolve_effective_pipedream_config(state, &auth.user_id)
                .await
                .map(|(c, _)| c.is_some())
                .unwrap_or(false),
            "composio" => resolve_effective_composio_config(state, &auth.user_id)
                .await
                .map(|(c, _)| c.is_some())
                .unwrap_or(false),
            _ => true,
        };
        return Ok(Json(json!({
            "ok": true,
            "installed": app.installed,
            "plugin_id": app.id,
            "version": app.version,
            "source": app.source,
            "installKind": app.install_kind,
            "requiresLocalConfirm": app.requires_local_confirm,
            "platformConfigured": platform_configured,
            "setupFields": fields_json,
            "plugin": {
                "plugin_id": app.id,
                "key": app.id,
                "name": app.title,
                "nameZh": app.title_zh,
                "description": app.description,
                "descriptionZh": app.description_zh,
                "version": app.version,
                "source": app.source,
                "installKind": app.install_kind,
                "endpointUrl": app.endpoint_url,
                "packageCommand": app.package_command,
                "packageArgs": app.package_args,
                "websiteUrl": app.website_url,
                "repositoryUrl": app.repository_url,
                "requiresLocalConfirm": app.requires_local_confirm,
                "setupFields": fields_json,
            },
            "connections": [],
        })));
    }

    Ok(Json(json!({
        "ok": false,
        "error": format!("No plugin with id '{plugin_id}'. Ids come from SearchPlugins. Run it and use the id it lists."),
    })))
}

fn is_non_empty_value(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(s) => !s.trim().is_empty(),
        _ => true,
    }
}

/// Apply user-supplied setup `values` to an owner's plugin connection, separating non-secret
/// fields (`config.values`) from secret fields (encrypted via `set_connection_secrets`).
async fn apply_values_to_installed_plugin(
    state: &AppState,
    repo: &Spec010PluginRepo,
    auth: &AuthContext,
    plugin_key: &str,
    manifest: Option<&PluginManifest>,
    raw_values: &Map<String, Value>,
) -> ApiResult<Option<Uuid>> {
    for key in raw_values.keys() {
        let upper = key.to_ascii_uppercase();
        if OPERATOR_ONLY_FIELD_KEYS.contains(&upper.as_str())
            || upper.starts_with("BOTSEAT_RUNTIME_")
        {
            return Err(ApiError::bad_request(
                "operator_only_field_forbidden",
                format!("Field '{key}' is operator-managed and cannot be modified by bot tools"),
            ));
        }
    }

    let conns: Vec<PluginConnection> = repo
        .list_connections(Some(plugin_key))
        .await?
        .into_iter()
        .filter(|c| connection_visible_to(c, auth))
        .collect();

    let conn = match conns.into_iter().next() {
        Some(c) => c,
        None => {
            let now = Utc::now();
            let cid = new_uuid_v7();
            let label = manifest
                .map(|m| m.name.en.clone())
                .unwrap_or_else(|| plugin_key.to_owned());
            let c = PluginConnection {
                id: cid,
                plugin_key: plugin_key.to_owned(),
                account_label: label,
                status: PluginConnectionStatus::Disconnected,
                config: json!({
                    "ownerUserId": auth.user_id,
                    "source": "internal_tool",
                    "values": {},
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
            repo.insert_connection(&c).await?;
            c
        }
    };

    if raw_values.is_empty() {
        return Ok(Some(conn.id));
    }

    let mut declared_fields: BTreeMap<String, bool> = BTreeMap::new();
    let mut required_keys: BTreeSet<String> = BTreeSet::new();
    if let Some(m) = manifest {
        for f in &m.setup_fields {
            declared_fields.insert(f.name.clone(), f.secret);
            if f.required {
                required_keys.insert(f.name.clone());
            }
        }
        for cdef in &m.connections {
            if let Some(ref setup) = cdef.setup {
                for f in &setup.fields {
                    declared_fields.insert(f.name.clone(), f.secret);
                    if f.required {
                        required_keys.insert(f.name.clone());
                    }
                }
            }
        }
    }

    let mut plain_map = conn
        .config
        .get("values")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut secret_map = repo
        .decrypt_connection_secrets(&conn, &state.config.auth_secret)
        .await
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    for (k, v) in raw_values {
        let is_secret = declared_fields.get(k).copied().unwrap_or_else(|| {
            let kl = k.to_ascii_lowercase();
            declared_fields.is_empty()
                || kl.contains("secret")
                || kl.contains("token")
                || kl.contains("key")
                || kl.contains("password")
        });
        if is_secret {
            secret_map.insert(k.clone(), v.clone());
        } else {
            plain_map.insert(k.clone(), v.clone());
        }
    }

    let mut next_cfg = conn.config.clone();
    let next_gen = next_cfg
        .get("runtime_generation")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        + 1;
    if let Some(obj) = next_cfg.as_object_mut() {
        obj.insert("values".to_owned(), Value::Object(plain_map.clone()));
        obj.insert("runtime_generation".to_owned(), json!(next_gen));
    }

    let auth_kind = manifest.map(manifest_auth_kind).unwrap_or("none");
    let all_required_present = required_keys.iter().all(|k| {
        plain_map.get(k).is_some_and(is_non_empty_value)
            || secret_map.get(k).is_some_and(is_non_empty_value)
    });
    let next_status = if matches!(auth_kind, "none" | "api_key") && all_required_present {
        PluginConnectionStatus::Ready
    } else {
        conn.status
    };
    let next_error = if next_status == PluginConnectionStatus::Ready {
        None
    } else {
        conn.last_error.as_deref()
    };

    repo.update_connection_state(conn.id, next_status, &next_cfg, None, next_error)
        .await?;

    if !secret_map.is_empty() {
        repo.set_connection_secrets(
            conn.id,
            &state.config.auth_secret,
            &Value::Object(secret_map),
        )
        .await?;
    }

    Ok(Some(conn.id))
}

fn map_online_field_values(
    fields: &[OnlineDirectoryField],
    raw_values: Option<&Map<String, Value>>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(map) = raw_values else {
        return out;
    };
    let stringify = |v: &Value| -> Option<String> {
        match v {
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
            Value::Number(n) => Some(n.to_string()),
            Value::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    };
    for (k, v) in map {
        if let Some(s) = stringify(v) {
            out.insert(k.clone(), s);
        }
    }
    for f in fields {
        if out.contains_key(&f.key) {
            continue;
        }
        if let Some(ref hname) = f.header_name
            && let Some(val) = map.get(hname).and_then(stringify)
        {
            out.insert(f.key.clone(), val);
            continue;
        }
        if let Some(bare) = f
            .key
            .strip_prefix("env:")
            .or_else(|| f.key.strip_prefix("header:"))
            && let Some(val) = map.get(bare).and_then(stringify)
        {
            out.insert(f.key.clone(), val);
        }
    }
    out
}

/// `InstallPlugin` internal tool handler.
pub async fn install_plugin(
    state: &AppState,
    bot: &Bot,
    arguments: &Value,
) -> ApiResult<Json<Value>> {
    let plugin_id = resolve_plugin_id_arg(arguments, "InstallPlugin")?;
    let raw_values = arguments.get("values").and_then(Value::as_object);
    let confirm_local_package = arguments
        .get("confirm_local_package")
        .or_else(|| arguments.get("confirmLocalPackage"))
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let auth = bot_auth_context(state, bot);
    let repo = Spec010PluginRepo::new(state.pool.clone());
    let snap = load_marketplace_snapshot(state, bot, &auth).await?;

    // 1. Idempotent path: already installed (matching exact `plugin_key` OR online directory `plugin_id`)
    if let Some(installed_key) = resolve_installed_plugin_key(&snap, &plugin_id)
        && let Some(existing) = repo.get_installation(&installed_key).await?
    {
        // Enforce enterprise Hub authorization even when already installed so revoked or
        // fail-closed enterprise plugins can NEVER be re-enabled or reconfigured via InstallPlugin.
        if snap.is_enterprise_managed {
            if snap.policy_unavailable() {
                return Err(ApiError::unavailable(
                    "enterprise_plugin_policy_unavailable",
                    "Enterprise Hub plugin policy is currently unavailable; please retry shortly.",
                ));
            }
            let revoked = snap.is_revoked(&installed_key);
            let authorized_card = snap.card_for(&installed_key).is_some() && !revoked;
            if !authorized_card {
                return Err(ApiError::forbidden(
                    "enterprise_plugin_policy",
                    format!(
                        "Plugin '{installed_key}' has been revoked or is not authorized by enterprise Hub policy."
                    ),
                ));
            }
            state.plugins.check_policy(
                &auth,
                Some(&installed_key),
                PluginPolicyAction::InstallPlugin,
            )?;
        }

        let manifest = find_builtin_manifest(&installed_key)
            .or_else(|| serde_json::from_value::<PluginManifest>(existing.manifest.clone()).ok());
        let conn_id = if let Some(vals) = raw_values {
            apply_values_to_installed_plugin(
                state,
                &repo,
                &auth,
                &installed_key,
                manifest.as_ref(),
                vals,
            )
            .await?
        } else {
            snap.connections
                .iter()
                .find(|c| c.plugin_key == installed_key)
                .map(|c| c.id)
        };
        state.wakeup.notify();
        let Json(detail) =
            Box::pin(get_plugin(state, bot, &json!({ "plugin_id": plugin_id }))).await?;
        return Ok(Json(json!({
            "ok": true,
            "plugin_id": plugin_id,
            "pluginKey": installed_key,
            "status": "installed",
            "alreadyInstalled": true,
            "connectionId": conn_id,
            "detail": detail,
        })));
    }

    // 2. Built-in marketplace plugin or Enterprise Hub-authorized plugin
    let in_visible_catalog = snap.card_for(&plugin_id).is_some_and(|c| {
        !c.get("revokedByPolicy")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    });
    let is_builtin = find_builtin_manifest(&plugin_id).is_some();

    if in_visible_catalog || is_builtin {
        if snap.is_enterprise_managed && !in_visible_catalog {
            if snap.policy_unavailable() {
                return Err(ApiError::unavailable(
                    "enterprise_plugin_policy_unavailable",
                    "Enterprise Hub plugin policy is currently unavailable; please retry shortly.",
                ));
            }
            return Err(ApiError::forbidden(
                "enterprise_plugin_policy",
                format!(
                    "Enterprise bots can only install Hub-approved plugins; '{plugin_id}' is not authorized."
                ),
            ));
        }

        let (_, Json(install_resp)) = Box::pin(lifecycle::install_plugin(
            State(state.clone()),
            Extension(auth.clone()),
            Json(InstallPluginRequest {
                plugin_key: Some(plugin_id.clone()),
                manifest: None,
                source_id: None,
            }),
        ))
        .await?;

        let manifest = find_builtin_manifest(&plugin_id).or_else(|| {
            install_resp
                .get("installation")
                .and_then(|i| i.get("manifest"))
                .and_then(|m| serde_json::from_value::<PluginManifest>(m.clone()).ok())
        });
        let conn_id = if let Some(vals) = raw_values {
            apply_values_to_installed_plugin(
                state,
                &repo,
                &auth,
                &plugin_id,
                manifest.as_ref(),
                vals,
            )
            .await?
        } else {
            repo.list_connections(Some(&plugin_id))
                .await?
                .into_iter()
                .find(|c| connection_visible_to(c, &auth))
                .map(|c| c.id)
        };
        let synced_skills = install_resp
            .get("syncedSkills")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let Json(detail) =
            Box::pin(get_plugin(state, bot, &json!({ "plugin_id": plugin_id }))).await?;
        return Ok(Json(json!({
            "ok": true,
            "plugin_id": plugin_id,
            "pluginKey": plugin_id,
            "status": "installed",
            "alreadyInstalled": false,
            "connectionId": conn_id,
            "syncedSkills": synced_skills,
            "detail": detail,
        })));
    }

    // 3. Configured custom plugin source entry
    for src in &snap.sources {
        if let Some(entries) = src.catalog_cache.get("plugins").and_then(Value::as_array)
            && let Some(entry) = entries.iter().find(|e| {
                e.get("id")
                    .or_else(|| e.get("pluginKey"))
                    .and_then(Value::as_str)
                    == Some(plugin_id.as_str())
            })
        {
            if !snap.online_allowed {
                return Err(ApiError::forbidden(
                    "enterprise_plugin_policy",
                    "Enterprise policy forbids installing plugins from custom sources.",
                ));
            }
            let manifest =
                serde_json::from_value::<PluginManifest>(entry.clone()).unwrap_or_else(|_| {
                    let (name_en, name_zh) = localized_en_zh(entry.get("name"), &plugin_id);
                    let (desc_en, desc_zh) = localized_en_zh(entry.get("description"), "");
                    PluginManifest {
                        schema_version: 1,
                        key: plugin_id.clone(),
                        version: entry
                            .get("version")
                            .and_then(Value::as_str)
                            .unwrap_or("1.0.0")
                            .to_owned(),
                        name: PluginLocalizedText {
                            en: name_en,
                            zh_cn: name_zh,
                        },
                        description: PluginLocalizedText {
                            en: desc_en,
                            zh_cn: desc_zh,
                        },
                        components: vec![ComponentKind::Mcp],
                        icon_data_url: None,
                        personal_mode_only: false,
                        author: Some(src.name.clone()),
                        connections: Vec::new(),
                        skills: Vec::new(),
                        setup_fields: Vec::new(),
                        upstream: None,
                        runtime_assets: Vec::new(),
                    }
                });
            let (_, Json(install_resp)) = Box::pin(lifecycle::install_plugin(
                State(state.clone()),
                Extension(auth.clone()),
                Json(InstallPluginRequest {
                    plugin_key: None,
                    manifest: Some(manifest.clone()),
                    source_id: Some(src.id),
                }),
            ))
            .await?;
            let conn_id = if let Some(vals) = raw_values {
                apply_values_to_installed_plugin(
                    state,
                    &repo,
                    &auth,
                    &plugin_id,
                    Some(&manifest),
                    vals,
                )
                .await?
            } else {
                None
            };
            let Json(detail) =
                Box::pin(get_plugin(state, bot, &json!({ "plugin_id": plugin_id }))).await?;
            return Ok(Json(json!({
                "ok": true,
                "plugin_id": plugin_id,
                "pluginKey": plugin_id,
                "status": "installed",
                "alreadyInstalled": false,
                "connectionId": conn_id,
                "syncedSkills": install_resp.get("syncedSkills").and_then(Value::as_u64).unwrap_or(0),
                "detail": detail,
            })));
        }
    }

    // 4. Online directory & managed catalog plugins (`modelscope:`, `github:`, `mcp-registry:`, `pipedream:`, `composio:`)
    let is_online_id = plugin_id.starts_with("modelscope:")
        || plugin_id.starts_with("github:")
        || plugin_id.starts_with("mcp-registry:")
        || plugin_id.starts_with("pipedream:")
        || plugin_id.starts_with("composio:");

    if is_online_id {
        if !snap.online_allowed {
            return Err(ApiError::forbidden(
                "enterprise_plugin_policy",
                "Enterprise policy forbids installing plugins from public online sources.",
            ));
        }

        // Managed SaaS connectors (`pipedream:<slug>` / `composio:<slug>`)
        if let Some(slug) = plugin_id
            .strip_prefix("pipedream:")
            .or_else(|| plugin_id.strip_prefix("composio:"))
        {
            let is_pipedream = plugin_id.starts_with("pipedream:");
            let slug_trimmed = slug.trim();
            if slug_trimmed.is_empty() {
                return Err(ApiError::bad_request(
                    "invalid_plugin_id",
                    "Managed connector plugin_id must include an app slug.",
                ));
            }
            let platform_ready = if is_pipedream {
                resolve_effective_pipedream_config(state, &auth.user_id)
                    .await
                    .map(|(c, _)| c.is_some())
                    .unwrap_or(false)
            } else {
                resolve_effective_composio_config(state, &auth.user_id)
                    .await
                    .map(|(c, _)| c.is_some())
                    .unwrap_or(false)
            };

            if platform_ready
                && raw_values.is_none_or(Map::is_empty)
                && let Some(app) = resolve_online_app_detail(state, &auth, &plugin_id).await?
            {
                let (_, Json(res)) = Box::pin(online_directory::install_online_directory_app(
                    State(state.clone()),
                    Extension(auth.clone()),
                    Json(InstallOnlineAppRequest {
                        app,
                        values: BTreeMap::new(),
                        confirm_local_package,
                        skip_probe: is_ephemeral_test_env(),
                    }),
                ))
                .await?;
                let installed_key = res
                    .get("pluginKey")
                    .or_else(|| res.get("connection").and_then(|c| c.get("pluginKey")))
                    .and_then(Value::as_str)
                    .unwrap_or(&plugin_id)
                    .to_owned();
                emit_plugin_installed_event(state, &installed_key, "1.0.0").await?;
                return Ok(Json(json!({
                    "ok": true,
                    "plugin_id": plugin_id,
                    "pluginKey": installed_key,
                    "status": "installed",
                    "alreadyInstalled": false,
                    "connectionId": res.get("connection").and_then(|c| c.get("id")).cloned().unwrap_or(Value::Null),
                    "detail": res,
                })));
            }

            let vendor = if is_pipedream {
                Vendor::Pipedream
            } else {
                Vendor::Composio
            };
            let label = if is_pipedream {
                "Pipedream"
            } else {
                "Composio"
            };
            let matched_name = managed_snapshot::search(vendor, slug_trimmed, 20)
                .into_iter()
                .find(|(s, _)| s.eq_ignore_ascii_case(slug_trimmed))
                .map(|(_, n)| n);
            if matched_name.is_none() && raw_values.is_none_or(Map::is_empty) {
                return Err(ApiError::not_found(
                    "plugin_not_found",
                    format!(
                        "No plugin with id '{plugin_id}'. Ids come from SearchPlugins. Run it and use the id it lists."
                    ),
                ));
            }
            let display_name = matched_name.unwrap_or_else(|| slug_trimmed.to_owned());
            let now = Utc::now();
            let manifest_json = json!({
                "schemaVersion": 1,
                "key": plugin_id,
                "version": "1.0.0",
                "name": {
                    "en": display_name,
                    "zhCn": Value::Null,
                },
                "description": {
                    "en": format!("{label} managed connector for {display_name}"),
                    "zhCn": format!("通过 {label} 托管连接器接入 {display_name}。"),
                },
                "components": ["mcp"],
                "personalModeOnly": true,
                "author": label,
                "connections": [{
                    "id": "managed",
                    "transport": "http",
                    "auth": "oauth",
                }],
                "skills": [],
                "setupFields": [],
                "runtimeAssets": [],
            });
            let inst = PluginInstallation {
                id: new_uuid_v7(),
                plugin_key: plugin_id.clone(),
                version: "1.0.0".to_owned(),
                source_id: None,
                status: PluginInstallationStatus::Installed,
                manifest: manifest_json,
                install_path: format!("managed://{plugin_id}"),
                sha256: sha256_hex_bytes(plugin_id.as_bytes()),
                created_at: now,
                updated_at: now,
            };
            repo.upsert_installation(&inst).await?;

            let has_values = raw_values.is_some_and(|m| !m.is_empty());
            let cid = new_uuid_v7();
            let conn = PluginConnection {
                id: cid,
                plugin_key: plugin_id.clone(),
                account_label: display_name,
                status: if has_values {
                    PluginConnectionStatus::Ready
                } else {
                    PluginConnectionStatus::NeedsAuth
                },
                config: json!({
                    "ownerUserId": auth.user_id,
                    "source": "internal_tool",
                    "onlineDirectoryId": plugin_id,
                    "runtime_generation": 1,
                }),
                secrets_enc: None,
                device_link_state: None,
                poll_lease_owner: None,
                poll_lease_expires_at: None,
                last_error: if has_values {
                    None
                } else {
                    Some(format!(
                        "Configure {label} credentials and complete sign-in in BotSeat Settings -> Plugins."
                    ))
                },
                created_at: now,
                updated_at: now,
            };
            repo.insert_connection(&conn).await?;
            if let Some(vals) = raw_values.filter(|m| !m.is_empty()) {
                repo.set_connection_secrets(
                    cid,
                    &state.config.auth_secret,
                    &Value::Object(vals.clone()),
                )
                .await?;
            }
            emit_plugin_installed_event(state, &plugin_id, "1.0.0").await?;
            let Json(detail) =
                Box::pin(get_plugin(state, bot, &json!({ "plugin_id": plugin_id }))).await?;
            return Ok(Json(json!({
                "ok": true,
                "plugin_id": plugin_id,
                "pluginKey": plugin_id,
                "status": "installed",
                "alreadyInstalled": false,
                "connectionId": cid,
                "requiresPlatformSetup": !has_values,
                "detail": detail,
            })));
        }

        // Real online directory installation (`modelscope:`, `github:`, `mcp-registry:`)
        let Some(app) = resolve_online_app_detail(state, &auth, &plugin_id).await? else {
            return Err(ApiError::not_found(
                "plugin_not_found",
                format!(
                    "No plugin with id '{plugin_id}'. Ids come from SearchPlugins. Run it and use the id it lists."
                ),
            ));
        };
        if app.install_kind == "unsupported" {
            return Err(ApiError::bad_request(
                "unsupported_online_app",
                format!(
                    "Online plugin '{plugin_id}' does not expose a BotSeat-compatible install recipe."
                ),
            ));
        }

        let mapped_values = map_online_field_values(&app.fields, raw_values);
        let missing: Vec<Value> = app
            .fields
            .iter()
            .filter(|f| {
                if !f.required {
                    return false;
                }
                let supplied = mapped_values
                    .get(&f.key)
                    .is_some_and(|v| !v.trim().is_empty());
                let has_default = !f.secret
                    && f.default_value
                        .as_deref()
                        .is_some_and(|v| !v.trim().is_empty());
                !supplied && !has_default
            })
            .map(|f| {
                json!({
                    "key": f.key,
                    "label": f.label,
                    "secret": f.secret,
                    "description": f.description,
                })
            })
            .collect();
        if !missing.is_empty() {
            return Err(ApiError::bad_request(
                "missing_required_field",
                format!(
                    "Required setup fields are missing for '{plugin_id}': {}",
                    missing
                        .iter()
                        .filter_map(|m| m.get("key").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }

        let app_version = if app.version.trim().is_empty() {
            "1.0.0".to_owned()
        } else {
            app.version.clone()
        };
        let (_, Json(install_res)) = Box::pin(online_directory::install_online_directory_app(
            State(state.clone()),
            Extension(auth.clone()),
            Json(InstallOnlineAppRequest {
                app,
                values: mapped_values,
                confirm_local_package,
                skip_probe: is_ephemeral_test_env(),
            }),
        ))
        .await?;

        let installed_key = install_res
            .get("pluginKey")
            .and_then(Value::as_str)
            .unwrap_or(&plugin_id)
            .to_owned();
        emit_plugin_installed_event(state, &installed_key, &app_version).await?;
        let conn_id = install_res
            .get("connection")
            .and_then(|c| c.get("id"))
            .cloned()
            .unwrap_or(Value::Null);
        let Json(detail) =
            Box::pin(get_plugin(state, bot, &json!({ "plugin_id": plugin_id }))).await?;
        return Ok(Json(json!({
            "ok": true,
            "plugin_id": plugin_id,
            "pluginKey": installed_key,
            "status": "installed",
            "alreadyInstalled": false,
            "connectionId": conn_id,
            "toolCount": install_res.get("toolCount").and_then(Value::as_u64).unwrap_or(0),
            "syncedSkills": install_res.get("syncedSkills").and_then(Value::as_u64).unwrap_or(0),
            "detail": detail,
        })));
    }

    Err(ApiError::not_found(
        "plugin_not_found",
        format!(
            "No plugin with id '{plugin_id}'. Ids come from SearchPlugins. Run it and use the id it lists."
        ),
    ))
}

async fn emit_plugin_installed_event(
    state: &AppState,
    plugin_key: &str,
    version: &str,
) -> ApiResult<()> {
    let mut tx = state.pool.begin().await?;
    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::PLUGIN_INSTALLED.to_owned(),
            entity_id: Some(plugin_key.to_owned()),
            payload: json!({ "pluginKey": plugin_key, "version": version }),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilingual_tokenizer_handles_english_and_chinese() {
        let en = tokenize_bilingual_query("track Linear tickets");
        assert!(en.contains(&"linear".to_owned()));
        assert!(en.contains(&"tickets".to_owned()));

        let zh = tokenize_bilingual_query("飞书机器人");
        assert!(zh.contains(&"飞书机器人".to_owned()));
        assert!(zh.contains(&"飞书".to_owned()));
        assert!(zh.contains(&"机器".to_owned()));

        assert!(is_effective_browse_query(""));
        assert!(is_effective_browse_query("可用插件"));
        assert!(is_effective_browse_query("可以安装的插件"));
        assert!(is_effective_browse_query("available plugins"));
        assert!(!is_effective_browse_query("飞书插件"));
    }

    #[test]
    fn rank_candidates_matches_chinese_and_english_and_browse_stop_words() {
        let make = |id: &str, name: &str, zh: &str, desc_zh: &str| SearchCandidate {
            plugin_id: id.to_owned(),
            name_en: name.to_owned(),
            name_zh: Some(zh.to_owned()),
            description_en: format!("{name} connector"),
            description_zh: Some(desc_zh.to_owned()),
            category: "communication".to_owned(),
            source: "builtin".to_owned(),
            is_builtin: true,
            skill_text: String::new(),
            tips_text: String::new(),
            payload: json!({ "plugin_id": id }),
        };
        let items = vec![
            make(
                "feishu-bot",
                "Feishu Bot",
                "飞书机器人",
                "接入飞书消息与群聊",
            ),
            make("email", "Email", "邮件", "通过 IMAP/SMTP 收发邮件"),
            make(
                "notion",
                "Notion",
                "Notion 笔记",
                "读写 Notion 文档与数据库",
            ),
        ];

        let zh_hits = rank_candidates(items.clone(), "飞书");
        assert_eq!(zh_hits.len(), 1);
        assert_eq!(zh_hits[0].plugin_id, "feishu-bot");

        let en_hits = rank_candidates(items.clone(), "notion");
        assert_eq!(en_hits.len(), 1);
        assert_eq!(en_hits[0].plugin_id, "notion");

        let browse_hits = rank_candidates(items, "可用插件");
        assert_eq!(browse_hits.len(), 3);
    }

    #[test]
    fn resolve_plugin_id_accepts_aliases_and_rejects_conflicts() {
        assert_eq!(
            resolve_plugin_id_arg(&json!({ "plugin_id": "notion" }), "GetPlugin").unwrap(),
            "notion"
        );
        assert_eq!(
            resolve_plugin_id_arg(&json!({ "pluginKey": "email" }), "GetPlugin").unwrap(),
            "email"
        );
        assert_eq!(
            resolve_plugin_id_arg(&json!({ "plugin_id": "email", "id": "email" }), "GetPlugin")
                .unwrap(),
            "email"
        );
        let err = resolve_plugin_id_arg(
            &json!({ "plugin_id": "email", "id": "notion" }),
            "GetPlugin",
        )
        .unwrap_err();
        assert_eq!(api_error_code(&err), "ambiguous_plugin_arguments");
    }
}
