//! App-first Online Plugin Directory (`GET /api/plugins/online-directory`,
//! `GET /api/plugins/online-directory/app` & `POST /api/plugins/online-directory/install`).
//!
//! Sources, all searchable without any credentials:
//! * the official open MCP Registry (`https://registry.modelcontextprotocol.io/v0.1/servers`) for
//!   English keywords — normalized into guided app cards (`remote_free`, `remote_key`,
//!   `local_package`);
//! * ModelScope (魔搭) MCP marketplace (`online_modelscope`) for Chinese keywords and Chinese
//!   descriptions; its install recipe is resolved lazily through the detail endpoint;
//! * an offline Pipedream / Composio snapshot (`managed_snapshot`) so thousands of SaaS apps are
//!   discoverable before the user owns any account. Platform credentials are only requested when
//!   the user adds such an app; configured credentials switch to the live vendor catalog.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::PluginPolicyAction;
use botseat_core::enums::{PluginConnectionStatus, PluginInstallationStatus, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{PluginConnection, PluginInstallation};
use botseat_db::Spec010PluginRepo;
use botseat_plugins::host_gate::{DiscoveredMcpTool, filter_bot_visible_tools};
use botseat_plugins::managed_catalog::{ComposioConnector, PipedreamConnector};
use botseat_plugins::manifest::{
    ComponentKind, ConnectorAuth, ConnectorTransport, PluginConnectorDef, PluginLocalizedText,
    PluginManifest, sha256_hex_bytes,
};
use botseat_plugins::mcp_client::{
    DEFAULT_HTTP_MCP_TIMEOUT, HttpMcpClient, McpTransport, StdioMcpClient,
    is_enterprise_whitelisted_persistent_connector,
};
use botseat_plugins::package_cache::{
    PluginPackageCache, resolve_stdio_connector_launch_with_manifest,
};
use botseat_plugins::package_import::{import_plugin_zip, resolve_skill_content_from_files};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::plugins::managed_snapshot::{self, Vendor};
use crate::plugins::online_github;
use crate::plugins::online_modelscope;
use crate::plugins::webhooks_and_catalog::{
    ConnectComposioRequest, ConnectPipedreamRequest, connect_composio_app, connect_pipedream_app,
    resolve_effective_composio_config, resolve_effective_pipedream_config,
};
use crate::state::AppState;

pub const DEFAULT_MCP_REGISTRY_URL: &str = "https://registry.modelcontextprotocol.io/v0.1/servers";
const CACHE_TTL: Duration = Duration::from_secs(300);
const CACHE_MAX_ENTRIES: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineDirectoryField {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    /// `"header"` or `"env"`
    pub target: String,
    #[serde(default)]
    pub header_name: Option<String>,
    #[serde(default)]
    pub value_template: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub secret: bool,
    /// Plain (non-secret) value the form is prefilled with, e.g. `127.0.0.1`.
    #[serde(default)]
    pub default_value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineDirectoryApp {
    pub id: String,
    /// `"mcp_registry"` | `"modelscope"` | `"github_community"` | `"pipedream"` | `"composio"`
    pub source: String,
    pub title: String,
    #[serde(default)]
    pub title_zh: Option<String>,
    pub description: String,
    #[serde(default)]
    pub description_zh: Option<String>,
    pub version: String,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub website_url: Option<String>,
    #[serde(default)]
    pub repository_url: Option<String>,
    /// `"remote_free"` | `"remote_key"` | `"local_package"` | `"github_package"` |
    /// `"pipedream_oauth"` | `"composio_oauth"` | `"unsupported"` (no recipe BotSeat can run)
    pub install_kind: String,
    #[serde(default)]
    pub endpoint_url: Option<String>,
    #[serde(default)]
    pub package_command: Option<String>,
    #[serde(default)]
    pub package_args: Vec<String>,
    #[serde(default)]
    pub package_url: Option<String>,
    #[serde(default)]
    pub requires_local_confirm: bool,
    #[serde(default)]
    pub app_slug: Option<String>,
    #[serde(default)]
    pub fields: Vec<OnlineDirectoryField>,
    #[serde(default)]
    pub installed: bool,
    /// List card only: the install recipe must be fetched from the detail endpoint first.
    #[serde(default)]
    pub needs_detail: bool,
}

#[derive(Debug, Clone)]
struct CachedRegistryPage {
    fetched_at: Instant,
    items: Vec<OnlineDirectoryApp>,
    next_cursor: Option<String>,
}

fn registry_cache() -> &'static Mutex<HashMap<String, CachedRegistryPage>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedRegistryPage>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn registry_base_url() -> String {
    std::env::var("BOTSEAT_ONLINE_REGISTRY_URL")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MCP_REGISTRY_URL.to_owned())
}

#[derive(Debug, Deserialize)]
pub struct OnlineDirectoryQuery {
    pub q: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
    /// Optional single-source filter (e.g. `"github_community"` for the BotSeat Plugins view).
    pub source: Option<String>,
}

/// Composite paging state across sources, serialized as URL-safe base64 JSON.
/// `r`: next MCP Registry cursor (absent = registry exhausted or not queried);
/// `m`: next 1-based ModelScope page (absent = ModelScope exhausted).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct DirectoryCursor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    r: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    m: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    g: Option<u32>,
}

impl DirectoryCursor {
    fn encode(&self) -> Option<String> {
        if self.r.is_none() && self.m.is_none() && self.g.is_none() {
            return None;
        }
        serde_json::to_vec(self)
            .ok()
            .map(|raw| URL_SAFE_NO_PAD.encode(raw))
    }

    /// Opaque cursors that are not ours are treated as a bare MCP Registry cursor so older
    /// clients that stored one keep working.
    fn decode(raw: &str) -> Self {
        URL_SAFE_NO_PAD
            .decode(raw)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_else(|| Self {
                r: Some(raw.to_owned()),
                m: None,
                g: None,
            })
    }
}

/// `GET /api/plugins/online-directory?q=&cursor=&limit=`
pub async fn get_online_directory(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<OnlineDirectoryQuery>,
) -> ApiResult<Json<Value>> {
    // Spec 014 (H5): Enterprise online directory browsing is gated by `allowCustomPluginSources`.
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageSource)?;
    let q_trimmed = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let cursor = query
        .cursor
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let limit = query.limit.unwrap_or(24).clamp(6, 50);
    let source_filter = query
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let only_github = source_filter == Some("github_community");

    let repo = Spec010PluginRepo::new(state.pool.clone());
    let installed_keys: BTreeSet<String> = repo
        .list_installations()
        .await?
        .into_iter()
        .map(|i| i.plugin_key)
        .collect();
    let installed_online_ids: BTreeSet<String> = repo
        .list_connections(None)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|c| {
            c.config
                .get("onlineDirectoryId")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();

    // The MCP Registry only indexes English metadata, so Chinese keywords go to ModelScope + GitHub.
    let cjk_query = q_trimmed.as_deref().is_some_and(contains_cjk);
    let first_page = cursor.is_none();
    let (reg_cursor, ms_page, gh_page) = match cursor.as_deref() {
        None => (None, Some(1), Some(1)),
        Some(raw) => {
            let c = DirectoryCursor::decode(raw);
            (c.r, c.m, c.g)
        }
    };
    let want_registry = !only_github && !cjk_query && (first_page || reg_cursor.is_some());
    let ms_page_size = if cjk_query {
        limit
    } else {
        (limit / 2).clamp(6, 24)
    };
    let gh_page_size = if only_github {
        limit.min(30)
    } else {
        (limit / 2).clamp(6, 12)
    };

    let q_ref = q_trimmed.as_deref();
    let (reg_res, ms_res, gh_res) = tokio::join!(
        async {
            if want_registry {
                Some(fetch_mcp_registry_page(q_ref, reg_cursor.as_deref(), limit).await)
            } else {
                None
            }
        },
        async {
            if only_github {
                return None;
            }
            match ms_page {
                Some(page) => Some(online_modelscope::fetch_list(q_ref, page, ms_page_size).await),
                None => None,
            }
        },
        async {
            if !online_github::is_enabled_for_runtime() {
                return None;
            }
            match gh_page {
                Some(page) => Some(online_github::fetch_list(q_ref, page, gh_page_size).await),
                None => None,
            }
        }
    );

    let mut items: Vec<OnlineDirectoryApp> = Vec::new();
    let mut sources: Vec<&'static str> = Vec::new();
    let mut failed_sources: Vec<&'static str> = Vec::new();
    let mut first_error: Option<ApiError> = None;
    let mut next = DirectoryCursor::default();

    // Place GitHub community `botseat-plugin` tagged plugins first so third-party ecosystem plugins
    // are immediately discoverable in the marketplace.
    match (gh_res, gh_page) {
        (Some(Ok(page)), Some(current)) => {
            items.extend(page.items);
            next.g = page.has_more.then_some(current + 1);
            sources.push("github_community");
        }
        (Some(Err(err)), _) => {
            failed_sources.push("github_community");
            first_error.get_or_insert(err);
        }
        _ => {}
    }

    match reg_res {
        Some(Ok((page_items, next_cursor))) => {
            items.extend(page_items);
            next.r = next_cursor;
            sources.push("mcp_registry");
        }
        Some(Err(err)) => {
            failed_sources.push("mcp_registry");
            first_error.get_or_insert(err);
        }
        None => {}
    }
    match (ms_res, ms_page) {
        (Some(Ok(page)), Some(current)) => {
            items.extend(page.items);
            next.m = page.has_more.then_some(current + 1);
            sources.push("modelscope");
        }
        (Some(Err(err)), _) => {
            failed_sources.push("modelscope");
            first_error.get_or_insert(err);
        }
        _ => {}
    }
    if first_page && !only_github {
        items.extend(
            managed_apps(
                &state,
                &auth.user_id,
                q_trimmed.as_deref(),
                cjk_query,
                &installed_keys,
                &mut sources,
            )
            .await,
        );
    }

    // Only fail the request when nothing could be loaded at all; partial results (including the
    // zero-network offline Pipedream/Composio snapshot) are still useful.
    if sources.is_empty()
        && let Some(err) = first_error
    {
        return Err(err);
    }

    for item in &mut items {
        if matches!(item.source.as_str(), "mcp_registry" | "modelscope") {
            let pkey = online_mcp_plugin_key(&item.id, &item.title);
            item.installed =
                installed_keys.contains(&pkey) || installed_online_ids.contains(&item.id);
        } else if item.source == "github_community" {
            let slug_installed = item
                .app_slug
                .as_deref()
                .is_some_and(|s| installed_keys.contains(s));
            item.installed = installed_online_ids.contains(&item.id) || slug_installed;
        }
    }

    let next_cursor = next.encode();
    Ok(Json(json!({
        "items": items,
        "nextCursor": next_cursor,
        "hasMore": next_cursor.is_some(),
        "sources": sources,
        "failedSources": failed_sources,
    })))
}

#[derive(Debug, Deserialize)]
pub struct OnlineDirectoryAppQuery {
    pub id: String,
}

/// `GET /api/plugins/online-directory/app?id=modelscope:<id>|github:<owner>/<repo>` — resolve a
/// list card into a fully guided app (install kind, endpoint / package URL / command & form fields).
pub async fn get_online_directory_app(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Query(query): Query<OnlineDirectoryAppQuery>,
) -> ApiResult<Json<Value>> {
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageSource)?;
    let id = query.id.trim();
    let repo = Spec010PluginRepo::new(state.pool.clone());
    if let Some(raw_repo) = id.strip_prefix("github:") {
        let mut app = online_github::fetch_detail(raw_repo).await?;
        let installed_keys: BTreeSet<String> = repo
            .list_installations()
            .await?
            .into_iter()
            .map(|i| i.plugin_key)
            .collect();
        let installed_by_conn = repo
            .list_connections(None)
            .await
            .unwrap_or_default()
            .iter()
            .any(|c| {
                c.config.get("onlineDirectoryId").and_then(Value::as_str) == Some(app.id.as_str())
            });
        app.installed = installed_by_conn
            || app
                .app_slug
                .as_deref()
                .is_some_and(|k| installed_keys.contains(k));
        return Ok(Json(json!({ "app": app })));
    }
    let raw_id = id.strip_prefix("modelscope:").ok_or_else(|| {
        ApiError::bad_request(
            "unsupported_online_app",
            "Only ModelScope and GitHub community list cards need a detail lookup",
        )
    })?;
    let mut app = online_modelscope::fetch_detail(raw_id).await?;
    let pkey = online_mcp_plugin_key(&app.id, &app.title);
    app.installed = repo
        .list_installations()
        .await?
        .iter()
        .any(|i| i.plugin_key == pkey);
    Ok(Json(json!({ "app": app })))
}

fn managed_app_card(
    vendor: Vendor,
    slug: String,
    name: String,
    description: Option<String>,
    icon_url: Option<String>,
    installed: bool,
) -> OnlineDirectoryApp {
    let (id_prefix, source, kind, label, website) = match vendor {
        Vendor::Pipedream => (
            "pipedream",
            "pipedream",
            "pipedream_oauth",
            "Pipedream",
            format!("https://pipedream.com/apps/{}", slug.replace('_', "-")),
        ),
        Vendor::Composio => (
            "composio",
            "composio",
            "composio_oauth",
            "Composio",
            "https://app.composio.dev".to_owned(),
        ),
    };
    let desc =
        description.unwrap_or_else(|| format!("Connect {name} through your {label} account"));
    let desc_zh = if contains_cjk(&desc) {
        Some(desc.clone())
    } else {
        known_app_zh_description(&slug)
            .map(str::to_owned)
            .or_else(|| Some(format!("通过 {label} 账号接入 {name} 的常用工具与操作。")))
    };
    OnlineDirectoryApp {
        id: format!("{id_prefix}:{slug}"),
        source: source.to_owned(),
        title: name,
        title_zh: None,
        description: desc,
        description_zh: desc_zh,
        version: "1.0.0".to_owned(),
        icon_url,
        website_url: Some(website),
        repository_url: None,
        install_kind: kind.to_owned(),
        endpoint_url: None,
        package_command: None,
        package_args: Vec::new(),
        package_url: None,
        requires_local_confirm: false,
        app_slug: Some(slug),
        fields: Vec::new(),
        installed,
        needs_detail: false,
    }
}

const MANAGED_SNAPSHOT_LIMIT: usize = 6;

/// Pipedream / Composio apps for the first page. With platform credentials configured the live
/// vendor catalog is used (richer text); otherwise a text query falls back to the offline
/// snapshot, so users can discover these apps before creating any account.
async fn managed_apps(
    state: &AppState,
    user_id: &str,
    q: Option<&str>,
    cjk_query: bool,
    installed_keys: &BTreeSet<String>,
    sources: &mut Vec<&'static str>,
) -> Vec<OnlineDirectoryApp> {
    let mut out = Vec::new();
    let mut pipedream_live = false;
    let mut composio_live = false;

    if let Ok((Some(pd_cfg), _)) = resolve_effective_pipedream_config(state, user_id).await
        && let Ok(pd) = PipedreamConnector::new(pd_cfg)
        && let Ok(apps) = pd.list_apps(q).await
    {
        pipedream_live = true;
        sources.push("pipedream");
        for app in apps.into_iter().take(16) {
            let slug = app.name_slug.clone();
            let installed = installed_keys.contains(&format!("pipedream.{slug}"));
            out.push(managed_app_card(
                Vendor::Pipedream,
                slug,
                app.name,
                app.description,
                None,
                installed,
            ));
        }
    }

    if let Ok((Some(comp_cfg), _)) = resolve_effective_composio_config(state, user_id).await {
        let fingerprint =
            sha256_hex_bytes(format!("{}|{}", comp_cfg.api_base_url, comp_cfg.api_key).as_bytes());
        if let Ok(comp) = ComposioConnector::new(comp_cfg)
            && let Ok(mut apps) = cached_composio_apps(&comp, &fingerprint).await
        {
            composio_live = true;
            sources.push("composio");
            if let Some(q) = q {
                let ql = q.to_ascii_lowercase();
                apps.retain(|a| {
                    a.key.to_ascii_lowercase().contains(&ql)
                        || a.name.to_ascii_lowercase().contains(&ql)
                        || a.description
                            .as_deref()
                            .unwrap_or_default()
                            .to_ascii_lowercase()
                            .contains(&ql)
                });
            }
            for app in apps.into_iter().take(12) {
                let installed =
                    installed_keys.contains(&format!("composio.{}", app.key.to_ascii_lowercase()));
                out.push(managed_app_card(
                    Vendor::Composio,
                    app.key,
                    app.name,
                    app.description,
                    app.icon_url,
                    installed,
                ));
            }
        }
    }

    if let Some(q) = q.filter(|_| !cjk_query) {
        for (vendor, live, source) in [
            (Vendor::Pipedream, pipedream_live, "pipedream"),
            (Vendor::Composio, composio_live, "composio"),
        ] {
            if live {
                continue;
            }
            let hits = managed_snapshot::search(vendor, q, MANAGED_SNAPSHOT_LIMIT);
            if hits.is_empty() {
                continue;
            }
            sources.push(source);
            for (slug, name) in hits {
                let installed =
                    match vendor {
                        Vendor::Pipedream => installed_keys
                            .contains(&format!("pipedream.{}", slug.to_ascii_lowercase())),
                        Vendor::Composio => installed_keys
                            .contains(&format!("composio.{}", slug.to_ascii_lowercase())),
                    };
                out.push(managed_app_card(vendor, slug, name, None, None, installed));
            }
        }
    }
    out
}

const COMPOSIO_CATALOG_TTL: Duration = Duration::from_secs(600);

type ComposioCatalogCache = Mutex<
    Option<(
        String,
        Instant,
        Vec<botseat_plugins::managed_catalog::ComposioAppInfo>,
    )>,
>;

/// Composio's v3 toolkit list is paged (up to 20 requests); cache it per credential so each
/// search does not re-download the catalog.
pub(crate) async fn cached_composio_apps(
    comp: &ComposioConnector,
    fingerprint: &str,
) -> Result<Vec<botseat_plugins::managed_catalog::ComposioAppInfo>, botseat_core::CoreError> {
    static CACHE: OnceLock<ComposioCatalogCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((fp, at, apps)) = guard.as_ref()
        && fp == fingerprint
        && at.elapsed() < COMPOSIO_CATALOG_TTL
    {
        return Ok(apps.clone());
    }
    let apps = comp.list_managed_apps().await?;
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((fingerprint.to_owned(), Instant::now(), apps.clone()));
    }
    Ok(apps)
}

async fn fetch_mcp_registry_page(
    q: Option<&str>,
    cursor: Option<&str>,
    limit: usize,
) -> ApiResult<(Vec<OnlineDirectoryApp>, Option<String>)> {
    let base = registry_base_url();
    let cache_key = format!(
        "{base}|q={}|c={}|l={limit}",
        q.unwrap_or(""),
        cursor.unwrap_or("")
    );

    if let Ok(guard) = registry_cache().lock()
        && let Some(hit) = guard.get(&cache_key)
        && hit.fetched_at.elapsed() < CACHE_TTL
    {
        return Ok((hit.items.clone(), hit.next_cursor.clone()));
    }

    let mut params: Vec<(String, String)> = vec![
        ("version".to_owned(), "latest".to_owned()),
        ("limit".to_owned(), limit.to_string()),
    ];
    let upstream_search = q.filter(|s| s.chars().count() >= 3);
    if let Some(s) = upstream_search {
        params.push(("search".to_owned(), s.to_owned()));
    }
    if let Some(c) = cursor {
        params.push(("cursor".to_owned(), c.to_owned()));
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .user_agent("BotSeat-OnlineDirectory/1.0")
        .build()
        .map_err(|e| ApiError::unavailable("online_directory_client_error", e.to_string()))?;

    let resp = client.get(&base).query(&params).send().await.map_err(|e| {
        ApiError::unavailable(
            "online_directory_unreachable",
            format!("Failed contacting online app directory: {e}"),
        )
    })?;

    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "online_directory_upstream_error",
            format!("Online app directory returned HTTP {}", resp.status()),
        ));
    }

    let body: Value = resp.json().await.map_err(|e| {
        ApiError::unavailable(
            "online_directory_invalid_json",
            format!("Invalid JSON from online app directory: {e}"),
        )
    })?;

    let raw_servers = body
        .get("servers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let next_cursor = body
        .get("metadata")
        .and_then(|m| m.get("nextCursor"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);

    let mut seen_ids = BTreeSet::new();
    let mut items = Vec::new();
    for entry in &raw_servers {
        let Some(app) = normalize_registry_entry(entry) else {
            continue;
        };
        if !seen_ids.insert(app.id.clone()) {
            continue;
        }
        items.push(app);
    }

    // For short queries (< 3 chars), filter locally so short keywords still work cleanly
    if let Some(q_short) = q
        && upstream_search.is_none()
    {
        let ql = q_short.to_lowercase();
        let hit = |text: &str| text.to_lowercase().contains(&ql);
        items.retain(|a| {
            hit(&a.title)
                || hit(&a.description)
                || hit(&a.id)
                || a.title_zh.as_deref().is_some_and(hit)
                || a.description_zh.as_deref().is_some_and(hit)
        });
    }

    if let Ok(mut guard) = registry_cache().lock() {
        if guard.len() >= CACHE_MAX_ENTRIES {
            guard.clear();
        }
        guard.insert(
            cache_key,
            CachedRegistryPage {
                fetched_at: Instant::now(),
                items: items.clone(),
                next_cursor: next_cursor.clone(),
            },
        );
    }

    Ok((items, next_cursor))
}

fn normalize_registry_entry(entry: &Value) -> Option<OnlineDirectoryApp> {
    let srv = entry.get("server").unwrap_or(entry);
    let raw_name = srv.get("name").and_then(Value::as_str)?.trim();
    if raw_name.is_empty() {
        return None;
    }

    let title = extract_plain_or_en_text(srv.get("title"))
        .unwrap_or_else(|| prettify_registry_name(raw_name));
    let title_zh = extract_zh_field(entry, srv, "title");
    let description = extract_plain_or_en_text(srv.get("description")).unwrap_or_default();
    let description_zh = extract_zh_field(entry, srv, "description").or_else(|| {
        if contains_cjk(&description) {
            Some(description.clone())
        } else {
            let tail = raw_name.rsplit('/').next().unwrap_or(raw_name);
            known_app_zh_description(tail)
                .or_else(|| known_app_zh_description(&title))
                .map(str::to_owned)
        }
    });
    let version = srv
        .get("version")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("1.0.0")
        .to_owned();
    let icon_url = srv
        .get("icons")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .filter_map(|i| i.get("src").and_then(Value::as_str))
                .find(|s| s.starts_with("https://") || s.starts_with("http://"))
        })
        .map(str::to_owned);
    let repository_url = srv
        .get("repository")
        .and_then(|r| r.get("url"))
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        .map(str::to_owned);
    let website_url = srv
        .get("websiteUrl")
        .and_then(Value::as_str)
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        .map(str::to_owned)
        .or_else(|| repository_url.clone());

    // Prefer remote HTTP / Streamable-HTTP endpoints (zero local runtime setup!)
    if let Some(remotes) = srv.get("remotes").and_then(Value::as_array) {
        let best_remote = remotes
            .iter()
            .find(|r| {
                let url = r.get("url").and_then(Value::as_str).unwrap_or("");
                let ty = r.get("type").and_then(Value::as_str).unwrap_or("");
                (url.starts_with("https://") || url.starts_with("http://"))
                    && !url.contains('{')
                    && matches!(ty, "streamable-http" | "http" | "sse" | "")
            })
            .or_else(|| {
                remotes.iter().find(|r| {
                    let url = r.get("url").and_then(Value::as_str).unwrap_or("");
                    (url.starts_with("https://") || url.starts_with("http://"))
                        && !url.contains('{')
                })
            });

        if let Some(remote) = best_remote {
            let endpoint = remote.get("url")?.as_str()?.trim().to_owned();
            let fields = extract_remote_header_fields(remote);
            let install_kind = if fields.is_empty() {
                "remote_free"
            } else {
                "remote_key"
            };
            return Some(OnlineDirectoryApp {
                id: format!("mcp-registry:{raw_name}"),
                source: "mcp_registry".to_owned(),
                title,
                title_zh,
                description,
                description_zh,
                version,
                icon_url,
                website_url,
                repository_url,
                install_kind: install_kind.to_owned(),
                endpoint_url: Some(endpoint),
                package_command: None,
                package_args: Vec::new(),
                package_url: None,
                requires_local_confirm: false,
                app_slug: None,
                fields,
                installed: false,
                needs_detail: false,
            });
        }
    }

    // Fallback to stdio npm / pypi package
    if let Some(packages) = srv.get("packages").and_then(Value::as_array) {
        for pkg in packages {
            let reg_type = pkg
                .get("registryType")
                .or_else(|| pkg.get("registry_type"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let identifier = pkg
                .get("identifier")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if identifier.is_empty() {
                continue;
            }
            let (cmd, args) = match reg_type.as_str() {
                "npm" => (
                    "npx".to_owned(),
                    vec!["-y".to_owned(), identifier.to_owned()],
                ),
                "pypi" => ("uvx".to_owned(), vec![identifier.to_owned()]),
                _ => continue,
            };
            let fields = extract_package_env_fields(pkg);
            return Some(OnlineDirectoryApp {
                id: format!("mcp-registry:{raw_name}"),
                source: "mcp_registry".to_owned(),
                title,
                title_zh,
                description,
                description_zh,
                version,
                icon_url,
                website_url,
                repository_url,
                install_kind: "local_package".to_owned(),
                endpoint_url: None,
                package_command: Some(cmd),
                package_args: args,
                package_url: None,
                requires_local_confirm: true,
                app_slug: None,
                fields,
                installed: false,
                needs_detail: false,
            });
        }
    }

    None
}

fn extract_remote_header_fields(remote: &Value) -> Vec<OnlineDirectoryField> {
    let mut out = Vec::new();
    let Some(headers) = remote.get("headers").and_then(Value::as_array) else {
        return out;
    };
    for h in headers {
        let Some(name) = h.get("name").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let template = h
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let has_placeholder = template
            .as_deref()
            .is_some_and(|t| t.contains('{') && t.contains('}'));
        let is_required = h
            .get("isRequired")
            .or_else(|| h.get("is_required"))
            .and_then(Value::as_bool)
            .unwrap_or(has_placeholder);
        let is_secret = h
            .get("isSecret")
            .or_else(|| h.get("is_secret"))
            .and_then(Value::as_bool)
            .unwrap_or(
                name.eq_ignore_ascii_case("authorization")
                    || name.to_ascii_lowercase().contains("key")
                    || name.to_ascii_lowercase().contains("token"),
            );

        // Skip fixed static non-secret headers that don't need user input
        if !has_placeholder && template.is_some() && !is_required && !is_secret {
            continue;
        }

        let placeholder_name = template
            .as_deref()
            .and_then(extract_placeholder_key)
            .unwrap_or_else(|| name.to_owned());
        let label = prettify_field_label(&placeholder_name);
        out.push(OnlineDirectoryField {
            key: format!("header:{name}"),
            label,
            description: h
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            target: "header".to_owned(),
            header_name: Some(name.to_owned()),
            value_template: if has_placeholder { template } else { None },
            required: is_required || has_placeholder,
            secret: is_secret,
            default_value: None,
        });
    }
    out
}

fn extract_package_env_fields(pkg: &Value) -> Vec<OnlineDirectoryField> {
    let mut out = Vec::new();
    let Some(envs) = pkg
        .get("environmentVariables")
        .or_else(|| pkg.get("environment_variables"))
        .and_then(Value::as_array)
    else {
        return out;
    };
    for env in envs {
        let Some(name) = env.get("name").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let is_required = env
            .get("isRequired")
            .or_else(|| env.get("is_required"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let is_secret = env
            .get("isSecret")
            .or_else(|| env.get("is_secret"))
            .and_then(Value::as_bool)
            .unwrap_or(
                name.to_ascii_lowercase().contains("key")
                    || name.to_ascii_lowercase().contains("token")
                    || name.to_ascii_lowercase().contains("secret"),
            );
        out.push(OnlineDirectoryField {
            key: format!("env:{name}"),
            label: prettify_field_label(name),
            description: env
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            target: "env".to_owned(),
            header_name: Some(name.to_owned()),
            value_template: None,
            required: is_required,
            secret: is_secret,
            default_value: None,
        });
    }
    out
}

pub(crate) fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn pick_zh_from_map(obj: &serde_json::Map<String, Value>) -> Option<String> {
    for key in ["zh-CN", "zh_CN", "zhCn", "zh_cn", "zh-Hans", "zh"] {
        if let Some(s) = obj
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_owned());
        }
    }
    None
}

fn extract_plain_or_en_text(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_owned());
    }
    if let Some(obj) = v.as_object() {
        for key in ["en", "en-US", "default"] {
            if let Some(s) = obj
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_owned());
            }
        }
        return pick_zh_from_map(obj);
    }
    None
}

/// Inspect upstream registry JSON for explicit Chinese localized metadata (`titleZh`/`descriptionZh`,
/// localized object `{ "zh-CN": ... }`, or `i18n` / `locales` / `translations` / `_meta.i18n`).
fn extract_zh_field(entry: &Value, srv: &Value, field: &str) -> Option<String> {
    // 1. Direct localized object on the field itself: `{ "zh-CN": "...", "en": "..." }`
    if let Some(obj) = srv.get(field).and_then(Value::as_object)
        && let Some(zh) = pick_zh_from_map(obj)
    {
        return Some(zh);
    }

    // 2. Explicit suffixed keys on `server`
    let suffixed = match field {
        "title" => ["titleZh", "title_zh", "titleZhCn", "nameZh", "name_zh"],
        "description" => [
            "descriptionZh",
            "description_zh",
            "descriptionZhCn",
            "summaryZh",
            "summary_zh",
        ],
        _ => ["", "", "", "", ""],
    };
    for key in suffixed {
        if !key.is_empty()
            && let Some(s) = srv
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            return Some(s.to_owned());
        }
    }

    // 3. Nested i18n / locales / translations maps on `server` or `_meta`
    let containers = [
        srv.get("i18n"),
        srv.get("locales"),
        srv.get("translations"),
        entry.get("_meta").and_then(|m| m.get("i18n")),
        entry.get("_meta").and_then(|m| m.get("locales")),
        entry.get("_meta").and_then(|m| m.get("translations")),
    ];
    for container in containers.into_iter().flatten() {
        let Some(map) = container.as_object() else {
            continue;
        };
        for locale_key in ["zh-CN", "zh_CN", "zhCn", "zh_cn", "zh-Hans", "zh"] {
            if let Some(s) = map
                .get(locale_key)
                .and_then(|loc| loc.get(field))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_owned());
            }
        }
    }

    None
}

/// Curated Chinese summaries strictly for exact well-known official apps when upstream only
/// provides English (never applied blindly to arbitrary third-party servers).
pub(crate) fn known_app_zh_description(raw_key: &str) -> Option<&'static str> {
    let norm: String = raw_key
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let trimmed = norm.trim_matches('_');
    match trimmed {
        "notion" => Some("搜索、阅读和整理 Notion 笔记、文档与数据库。"),
        "github" => Some("查看代码仓库、Issue、Pull Request 与代码提交记录。"),
        "gitlab" => Some("管理 GitLab 项目、议题、合并请求与流水线。"),
        "linear" => Some("查看、创建和更新 Linear 需求、缺陷与迭代进度。"),
        "figma" => Some("读取 Figma 设计稿节点、组件样式与标注信息。"),
        "stripe" => Some("查询和管理 Stripe 支付订单、客户、账单与订阅。"),
        "slack" => Some("读取和发送 Slack 频道消息、回复与团队动态。"),
        "discord" => Some("读取和发送 Discord 频道消息与社区通知。"),
        "telegram" => Some("收发 Telegram 消息并管理机器人会话。"),
        "gmail" => Some("搜索、阅读邮件并起草发送 Gmail 邮件。"),
        "google_calendar" => Some("查看、创建和调整 Google 日历日程安排。"),
        "google_drive" => Some("搜索与读取 Google Drive 云端文件。"),
        "google_sheets" => Some("读取和更新 Google Sheets 电子表格数据。"),
        "postgres" | "postgresql" => Some("查询 PostgreSQL 数据库表结构与只读 SQL 数据。"),
        "sqlite" => Some("浏览和查询 SQLite 数据库表与记录。"),
        "mysql" => Some("查询 MySQL 数据库表结构与数据。"),
        "mongodb" => Some("检索和查询 MongoDB 集合与文档数据。"),
        "redis" => Some("查看和读写 Redis 键值与缓存数据。"),
        "supabase" => Some("管理 Supabase 数据库、Edge Functions 与项目配置。"),
        "vercel" => Some("查看 Vercel 部署状态、项目日志与环境变量。"),
        "cloudflare" => Some("管理 Cloudflare Workers、DNS 与站点配置。"),
        "sentry" => Some("排查 Sentry 错误告警、堆栈追踪与异常趋势。"),
        "jira" => Some("查询、创建和流转 Jira 任务与项目工单。"),
        "confluence" => Some("搜索和阅读 Confluence 团队知识库文档。"),
        "airtable" => Some("查询和更新 Airtable 多维表格记录。"),
        "hubspot" => Some("查询和管理 HubSpot 客户、联系人与销售线索。"),
        "asana" => Some("管理 Asana 项目任务与协作进度。"),
        "trello" => Some("查看和更新 Trello 看板、列表与卡片。"),
        "context7" => Some("免密钥实时查询主流开发框架与 SDK 的最新官方文档。"),
        "brave_search" => Some("使用 Brave 搜索引擎进行实时网页与新闻检索。"),
        "exa" => Some("使用 Exa 进行高质量语义网页搜索与内容提取。"),
        "tavily" => Some("面向 AI 的实时网页检索与摘要提取服务。"),
        "firecrawl" => Some("抓取网页并转换为结构化 Markdown 内容。"),
        "playwright" | "puppeteer" => Some("控制无头浏览器访问网页、点击交互与截图。"),
        "filesystem" => Some("安全读写和浏览指定目录内的本地文件。"),
        "docker" => Some("查看和管理 Docker 容器、镜像与运行日志。"),
        "kubernetes" => Some("查看和诊断 Kubernetes 集群 Pod 与工作负载状态。"),
        "youtube" => Some("检索 YouTube 视频信息并提取字幕内容。"),
        _ => None,
    }
}

fn extract_placeholder_key(template: &str) -> Option<String> {
    let start = template.find('{')?;
    let rest = &template[start + 1..];
    let end = rest.find('}')?;
    let key = rest[..end].trim();
    if key.is_empty() {
        None
    } else {
        Some(key.to_owned())
    }
}

/// The user's value for a guided field, falling back to the field's prefilled plain default.
/// Secret fields never fall back, so a placeholder can never be saved as a credential.
fn resolve_field_value(
    values: &BTreeMap<String, String>,
    field: &OnlineDirectoryField,
) -> Option<String> {
    values
        .get(&field.key)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            field
                .default_value
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !field.secret)
                .map(str::to_owned)
        })
}

fn apply_value_template(template: Option<&str>, user_value: &str) -> String {
    let Some(tpl) = template else {
        return user_value.to_owned();
    };
    if let Some(start) = tpl.find('{')
        && let Some(end_rel) = tpl[start + 1..].find('}')
    {
        let end = start + 1 + end_rel;
        let prefix = &tpl[..start];
        let suffix = &tpl[end + 1..];
        // Avoid double-prefixing if the user already pasted "Bearer sk-..."
        if !prefix.is_empty()
            && user_value
                .to_ascii_lowercase()
                .starts_with(&prefix.to_ascii_lowercase())
        {
            return user_value.to_owned();
        }
        return format!("{prefix}{user_value}{suffix}");
    }
    user_value.to_owned()
}

pub(crate) fn prettify_registry_name(raw_name: &str) -> String {
    let tail = raw_name.rsplit('/').next().unwrap_or(raw_name);
    tail.split(['-', '_'])
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("mcp"))
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn prettify_field_label(raw: &str) -> String {
    raw.split(['_', '-'])
        .filter(|s| !s.is_empty())
        .map(|w| {
            let lower = w.to_ascii_lowercase();
            match lower.as_str() {
                "api" => "API".to_owned(),
                "url" => "URL".to_owned(),
                "id" => "ID".to_owned(),
                _ => {
                    let mut chars = lower.chars();
                    match chars.next() {
                        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                        None => String::new(),
                    }
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn online_mcp_plugin_key(id: &str, title: &str) -> String {
    let raw = id.strip_prefix("mcp-registry:").unwrap_or(id);
    let slug: String = raw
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
        .chars()
        .take(56)
        .collect();
    if slug.is_empty() {
        format!(
            "custom-mcp.{}",
            sha256_hex_bytes(title.as_bytes())[..8].to_owned()
        )
    } else {
        format!("custom-mcp.{slug}")
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallOnlineAppRequest {
    pub app: OnlineDirectoryApp,
    #[serde(default)]
    pub values: BTreeMap<String, String>,
    #[serde(default)]
    pub confirm_local_package: bool,
    #[serde(default)]
    pub skip_probe: bool,
}

/// `POST /api/plugins/online-directory/install`
pub async fn install_online_directory_app(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(req): Json<InstallOnlineAppRequest>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let app = req.app;

    // Pipedream / Composio apps delegate cleanly to existing managed-catalog connect flows
    if app.install_kind == "pipedream_oauth" {
        let slug = app.app_slug.unwrap_or_else(|| app.title.to_lowercase());
        return connect_pipedream_app(
            State(state),
            Extension(auth),
            Json(ConnectPipedreamRequest {
                app_slug: slug,
                client_id: None,
                client_secret: None,
                project_id: None,
                environment: None,
                api_base_url: None,
                remote_mcp_url: None,
            }),
        )
        .await;
    }
    if app.install_kind == "composio_oauth" {
        let slug = app
            .app_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| app.title.trim().to_ascii_lowercase());
        return connect_composio_app(
            State(state),
            Extension(auth),
            Json(ConnectComposioRequest {
                app_slug: (!slug.is_empty()).then_some(slug),
                app_name: (!app.title.trim().is_empty()).then_some(app.title),
                mode: None,
                api_key: None,
                mcp_url: None,
                api_base_url: None,
            }),
        )
        .await;
    }

    // Spec 014 (A1 / H5): Public online directory installation is unified under `allowCustomPluginSources`.
    state
        .plugins
        .check_policy(&auth, None, PluginPolicyAction::ManageSource)?;

    // Validate required guided fields
    for f in &app.fields {
        if f.required && resolve_field_value(&req.values, f).is_none() {
            return Err(ApiError::bad_request(
                "missing_required_field",
                format!("Required field '{}' is missing", f.label),
            ));
        }
    }

    let plugin_key = online_mcp_plugin_key(&app.id, &app.title);
    let now = Utc::now();
    let repo = Spec010PluginRepo::new(state.pool.clone());

    match app.install_kind.as_str() {
        "remote_free" | "remote_key" => {
            let endpoint = app
                .endpoint_url
                .as_deref()
                .map(str::trim)
                .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_online_app",
                        "Online remote app is missing a valid HTTP/HTTPS endpoint URL",
                    )
                })?
                .to_owned();

            let mut headers = BTreeMap::new();
            for f in &app.fields {
                if f.target != "header" {
                    continue;
                }
                let Some(val) = resolve_field_value(&req.values, f) else {
                    continue;
                };
                let hname = f.header_name.as_deref().unwrap_or(&f.key).to_owned();
                let rendered = apply_value_template(f.value_template.as_deref(), &val);
                headers.insert(hname, rendered);
            }

            let manifest = PluginManifest {
                schema_version: 1,
                key: plugin_key.clone(),
                version: app.version.clone(),
                name: PluginLocalizedText {
                    en: app.title.clone(),
                    zh_cn: Some(app.title_zh.clone().unwrap_or_else(|| app.title.clone())),
                },
                description: PluginLocalizedText {
                    en: app.description.clone(),
                    zh_cn: Some(
                        app.description_zh
                            .clone()
                            .unwrap_or_else(|| app.description.clone()),
                    ),
                },
                components: vec![ComponentKind::Mcp],
                icon_data_url: app.icon_url.clone(),
                personal_mode_only: false,
                author: None,
                connections: vec![PluginConnectorDef {
                    id: "remote".to_owned(),
                    transport: ConnectorTransport::Http,
                    auth: if headers.is_empty() {
                        ConnectorAuth::None
                    } else {
                        ConnectorAuth::Token
                    },
                    oauth: None,
                    endpoint: Some(endpoint.clone()),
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
            repo.upsert_installation(&PluginInstallation {
                id: new_uuid_v7(),
                plugin_key: plugin_key.clone(),
                version: app.version.clone(),
                source_id: None,
                status: PluginInstallationStatus::Installed,
                manifest: serde_json::to_value(&manifest).unwrap_or_else(|_| json!({})),
                install_path: format!("online-directory/{plugin_key}"),
                sha256: sha256_hex_bytes(app.id.as_bytes()),
                created_at: now,
                updated_at: now,
            })
            .await?;

            let mut visible_tools: Vec<DiscoveredMcpTool> = Vec::new();
            let mut last_error: Option<String> = None;

            let status = if !req.skip_probe {
                match HttpMcpClient::new(
                    endpoint.clone(),
                    headers.clone(),
                    DEFAULT_HTTP_MCP_TIMEOUT,
                ) {
                    Ok(client) => match client.initialize().await {
                        Ok(_) => match client.list_tools().await {
                            Ok(tools) => {
                                visible_tools = filter_bot_visible_tools(None, &tools);
                                PluginConnectionStatus::Ready
                            }
                            Err(e) => {
                                last_error = Some(e.to_core_error().message().to_owned());
                                PluginConnectionStatus::Error
                            }
                        },
                        Err(e) => {
                            last_error = Some(e.to_core_error().message().to_owned());
                            PluginConnectionStatus::Error
                        }
                    },
                    Err(e) => {
                        last_error = Some(e.to_core_error().message().to_owned());
                        PluginConnectionStatus::Error
                    }
                }
            } else {
                PluginConnectionStatus::Ready
            };

            let conn_id = new_uuid_v7();
            let conn = PluginConnection {
                id: conn_id,
                plugin_key: plugin_key.clone(),
                account_label: app.title,
                status,
                config: json!({
                    "ownerUserId": auth.user_id,
                    "transport": "http",
                    "url": endpoint,
                    "websiteUrl": app.website_url,
                    "onlineDirectoryId": app.id,
                    "header_keys": headers.keys().collect::<Vec<_>>(),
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
            if !headers.is_empty() {
                repo.set_connection_secrets(
                    conn_id,
                    &state.config.auth_secret,
                    &json!({ "headers": headers }),
                )
                .await?;
            }

            Ok((
                StatusCode::CREATED,
                Json(json!({
                    "ok": true,
                    "pluginKey": plugin_key,
                    "connection": conn,
                    "toolCount": visible_tools.len(),
                    "tools": visible_tools,
                })),
            ))
        }
        "local_package" => {
            if auth.space_type == SpaceType::Enterprise {
                return Err(ApiError::forbidden(
                    "enterprise_stdio_forbidden",
                    "Enterprise space forbids running local stdio packages on the server",
                ));
            }
            if !req.confirm_local_package {
                return Err(ApiError::bad_request(
                    "local_package_confirm_required",
                    "Please confirm running this local package on your server",
                ));
            }
            let cmd = app
                .package_command
                .as_deref()
                .filter(|c| matches!(*c, "npx" | "uvx"))
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "unsupported_package_runner",
                        "Only npx and uvx package runners are supported",
                    )
                })?
                .to_owned();
            if app.package_args.is_empty() {
                return Err(ApiError::bad_request(
                    "invalid_online_app",
                    "Local package is missing package arguments",
                ));
            }

            let mut env = BTreeMap::new();
            for f in &app.fields {
                if f.target != "env" {
                    continue;
                }
                if let Some(val) = resolve_field_value(&req.values, f) {
                    let ename = f.header_name.as_deref().unwrap_or(&f.key).to_owned();
                    env.insert(ename, val);
                }
            }

            let manifest = PluginManifest {
                schema_version: 1,
                key: plugin_key.clone(),
                version: app.version.clone(),
                name: PluginLocalizedText {
                    en: app.title.clone(),
                    zh_cn: Some(app.title_zh.clone().unwrap_or_else(|| app.title.clone())),
                },
                description: PluginLocalizedText {
                    en: app.description.clone(),
                    zh_cn: Some(
                        app.description_zh
                            .clone()
                            .unwrap_or_else(|| app.description.clone()),
                    ),
                },
                components: vec![ComponentKind::Mcp],
                icon_data_url: app.icon_url.clone(),
                personal_mode_only: true,
                author: None,
                connections: vec![PluginConnectorDef {
                    id: "local".to_owned(),
                    transport: ConnectorTransport::Stdio,
                    auth: ConnectorAuth::None,
                    oauth: None,
                    endpoint: None,
                    headers: Default::default(),
                    command: Some(cmd.clone()),
                    args: app.package_args.clone(),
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
            repo.upsert_installation(&PluginInstallation {
                id: new_uuid_v7(),
                plugin_key: plugin_key.clone(),
                version: app.version.clone(),
                source_id: None,
                status: PluginInstallationStatus::Installed,
                manifest: serde_json::to_value(&manifest).unwrap_or_else(|_| json!({})),
                install_path: format!("online-directory/{plugin_key}"),
                sha256: sha256_hex_bytes(app.id.as_bytes()),
                created_at: now,
                updated_at: now,
            })
            .await?;

            let mut visible_tools: Vec<DiscoveredMcpTool> = Vec::new();
            let mut last_error: Option<String> = None;

            let status = if !req.skip_probe {
                let client = StdioMcpClient::new(
                    cmd.clone(),
                    app.package_args.clone(),
                    env.clone(),
                    DEFAULT_HTTP_MCP_TIMEOUT,
                );
                match client.list_tools().await {
                    Ok(tools) => {
                        visible_tools = filter_bot_visible_tools(None, &tools);
                        PluginConnectionStatus::Ready
                    }
                    Err(e) => {
                        last_error = Some(e.to_core_error().message().to_owned());
                        PluginConnectionStatus::Error
                    }
                }
            } else {
                PluginConnectionStatus::Ready
            };

            let conn_id = new_uuid_v7();
            let conn = PluginConnection {
                id: conn_id,
                plugin_key: plugin_key.clone(),
                account_label: app.title,
                status,
                config: json!({
                    "ownerUserId": auth.user_id,
                    "transport": "stdio",
                    "command": cmd,
                    "args": app.package_args,
                    "websiteUrl": app.website_url,
                    "onlineDirectoryId": app.id,
                    "env_keys": env.keys().collect::<Vec<_>>(),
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
            if !env.is_empty() {
                repo.set_connection_secrets(
                    conn_id,
                    &state.config.auth_secret,
                    &json!({ "env": env }),
                )
                .await?;
            }

            Ok((
                StatusCode::CREATED,
                Json(json!({
                    "ok": true,
                    "pluginKey": plugin_key,
                    "connection": conn,
                    "toolCount": visible_tools.len(),
                    "tools": visible_tools,
                })),
            ))
        }
        "github_package" => {
            let package_url = app
                .package_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_online_app",
                        "GitHub community plugin is missing a package archive URL",
                    )
                })?;

            let zip_bytes = online_github::download_package_zip(package_url).await?;
            let imported = import_plugin_zip(&zip_bytes, &BTreeSet::new())?;
            let manifest = imported.manifest;
            let has_stdio = manifest
                .connections
                .iter()
                .any(|c| c.transport == ConnectorTransport::Stdio);
            let enterprise_blocked_stdio = manifest.connections.iter().any(|c| {
                c.transport == ConnectorTransport::Stdio
                    && !is_enterprise_whitelisted_persistent_connector(
                        &manifest.key,
                        c.command.as_deref().unwrap_or(""),
                    )
            });
            if auth.space_type == SpaceType::Enterprise && enterprise_blocked_stdio {
                return Err(ApiError::forbidden(
                    "enterprise_stdio_forbidden",
                    "Enterprise space forbids running local stdio plugin packages on the server",
                ));
            }
            if has_stdio && !req.confirm_local_package {
                return Err(ApiError::bad_request(
                    "local_package_confirm_required",
                    "Please confirm running this community plugin package on your server",
                ));
            }

            let cache =
                PluginPackageCache::from_state_root(state.connector_supervisor.plugin_state_root());
            let materialized = cache.materialize_zip(&imported.archive_bytes)?;

            let gh_plugin_key = manifest.key.clone();
            let manifest_val = serde_json::to_value(&manifest).unwrap_or_else(|_| json!({}));
            repo.upsert_installation(&PluginInstallation {
                id: new_uuid_v7(),
                plugin_key: gh_plugin_key.clone(),
                version: manifest.version.clone(),
                source_id: None,
                status: PluginInstallationStatus::Installed,
                manifest: manifest_val,
                install_path: materialized.root_dir.display().to_string(),
                sha256: materialized.sha256,
                created_at: now,
                updated_at: now,
            })
            .await?;
            repo.set_installation_package_archive(&gh_plugin_key, Some(&imported.archive_bytes))
                .await?;

            // Hydrate bundled `SKILL.md` skills into `saved_skills`
            let skills_to_sync: Vec<(String, String, Option<String>, String)> = manifest
                .skills
                .iter()
                .map(|s| {
                    (
                        s.slug.clone(),
                        s.name.clone(),
                        s.description.clone(),
                        resolve_skill_content_from_files(s, &imported.files).unwrap_or_default(),
                    )
                })
                .collect();
            let synced_skills = repo
                .sync_plugin_skills(&gh_plugin_key, &skills_to_sync)
                .await
                .unwrap_or(0);

            // Split user-supplied setup fields into non-secret `values` and encrypted `secrets`
            let mut plain_values = serde_json::Map::new();
            let mut secret_values = serde_json::Map::new();
            for f in &app.fields {
                if let Some(val) = resolve_field_value(&req.values, f) {
                    if f.secret {
                        secret_values.insert(f.key.clone(), json!(val));
                    } else {
                        plain_values.insert(f.key.clone(), json!(val));
                    }
                }
            }
            let secrets_obj = if secret_values.is_empty() {
                json!({})
            } else {
                let mut m = secret_values.clone();
                m.insert("env".to_owned(), Value::Object(secret_values));
                Value::Object(m)
            };

            let first_conn = manifest.connections.first();
            let mut conn_cfg = json!({
                "ownerUserId": auth.user_id,
                "websiteUrl": app.website_url,
                "repositoryUrl": app.repository_url,
                "onlineDirectoryId": app.id,
                "values": Value::Object(plain_values),
                "runtime_generation": 1,
            });
            if let Some(cdef) = first_conn {
                match cdef.transport {
                    ConnectorTransport::Http => {
                        conn_cfg["transport"] = json!("http");
                        if let Some(ep) = &cdef.endpoint {
                            conn_cfg["url"] = json!(ep);
                        }
                    }
                    ConnectorTransport::Stdio => {
                        conn_cfg["transport"] = json!("stdio");
                        if let Some(cmd) = &cdef.command {
                            conn_cfg["command"] = json!(cmd);
                        }
                        if !cdef.args.is_empty() {
                            conn_cfg["args"] = json!(cdef.args);
                        }
                        if let Some(cwd) = &cdef.cwd {
                            conn_cfg["cwd"] = json!(cwd);
                        }
                        if cdef.persistent_state {
                            conn_cfg["persistentState"] = json!(true);
                        }
                    }
                    ConnectorTransport::Builtin => {
                        conn_cfg["transport"] = json!("builtin");
                    }
                }
            }

            let mut visible_tools: Vec<DiscoveredMcpTool> = Vec::new();
            let mut last_error: Option<String> = None;
            let status = if first_conn.is_none() || req.skip_probe {
                PluginConnectionStatus::Ready
            } else if let Some(cdef) = first_conn {
                match cdef.transport {
                    ConnectorTransport::Http => {
                        if let Some(ep) = cdef.endpoint.as_deref().filter(|e| !e.contains("${")) {
                            let mut headers = BTreeMap::new();
                            if let Some(tok) = secrets_obj
                                .get("API_TOKEN")
                                .or_else(|| secrets_obj.get("token"))
                                .and_then(Value::as_str)
                            {
                                headers.insert("Authorization".to_owned(), format!("Bearer {tok}"));
                            }
                            match HttpMcpClient::new(ep, headers, DEFAULT_HTTP_MCP_TIMEOUT) {
                                Ok(client) => match client.list_tools().await {
                                    Ok(tools) => {
                                        visible_tools =
                                            filter_bot_visible_tools(Some(cdef), &tools);
                                        PluginConnectionStatus::Ready
                                    }
                                    Err(e) => {
                                        last_error = Some(e.to_core_error().message().to_owned());
                                        PluginConnectionStatus::Error
                                    }
                                },
                                Err(e) => {
                                    last_error = Some(e.to_core_error().message().to_owned());
                                    PluginConnectionStatus::Error
                                }
                            }
                        } else {
                            PluginConnectionStatus::Ready
                        }
                    }
                    ConnectorTransport::Stdio => {
                        let runtime_env =
                            crate::plugins::resolve_plugin_runtime_env(&state, Some(&manifest))
                                .await?;
                        if let Some(launch) = resolve_stdio_connector_launch_with_manifest(
                            &conn_cfg,
                            Some(cdef),
                            Some(&manifest),
                            &secrets_obj,
                            Some(&materialized.root_dir),
                            &runtime_env,
                        ) {
                            let client = StdioMcpClient::new(
                                launch.command,
                                launch.args,
                                launch.env,
                                DEFAULT_HTTP_MCP_TIMEOUT,
                            )
                            .with_cwd(launch.cwd);
                            match client.list_tools().await {
                                Ok(tools) => {
                                    visible_tools = filter_bot_visible_tools(Some(cdef), &tools);
                                    PluginConnectionStatus::Ready
                                }
                                Err(e) => {
                                    last_error = Some(e.to_core_error().message().to_owned());
                                    PluginConnectionStatus::Error
                                }
                            }
                        } else {
                            PluginConnectionStatus::Ready
                        }
                    }
                    ConnectorTransport::Builtin => PluginConnectionStatus::Ready,
                }
            } else {
                PluginConnectionStatus::Ready
            };

            conn_cfg["tool_snapshot"] =
                serde_json::to_value(&visible_tools).unwrap_or_else(|_| json!([]));

            let conn_id = new_uuid_v7();
            let conn = PluginConnection {
                id: conn_id,
                plugin_key: gh_plugin_key.clone(),
                account_label: if manifest.name.en.trim().is_empty() {
                    app.title
                } else {
                    manifest.name.en
                },
                status,
                config: conn_cfg,
                secrets_enc: None,
                device_link_state: None,
                poll_lease_owner: None,
                poll_lease_expires_at: None,
                last_error,
                created_at: now,
                updated_at: now,
            };
            repo.insert_connection(&conn).await?;
            if secrets_obj.as_object().is_some_and(|m| !m.is_empty()) {
                repo.set_connection_secrets(conn_id, &state.config.auth_secret, &secrets_obj)
                    .await?;
            }

            Ok((
                StatusCode::CREATED,
                Json(json!({
                    "ok": true,
                    "pluginKey": gh_plugin_key,
                    "connection": conn,
                    "syncedSkills": synced_skills,
                    "toolCount": visible_tools.len(),
                    "tools": visible_tools,
                })),
            ))
        }
        other => Err(ApiError::bad_request(
            "unsupported_install_kind",
            format!("Unsupported online app install kind '{other}'"),
        )),
    }
}
