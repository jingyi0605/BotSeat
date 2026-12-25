//! Decentralized GitHub Community Plugin Discovery (`botseat-plugin` topic).
//!
//! Inspired by `magpie-community/plugins`: external developers keep plugins in their own public
//! GitHub repository with a root `plugin.json` (or `.cursor-plugin/plugin.json`) and add the
//! `botseat-plugin` topic (overridable via `BOTSEAT_GITHUB_PLUGIN_TOPIC`). BotSeat queries the
//! GitHub Repositories Search API (credential-free for public repos, or with optional
//! `BOTSEAT_GITHUB_TOKEN`) and lists matching plugins in the online marketplace within minutes.
//!
//! - List cards (`fetch_list`) are lightweight and set `needs_detail = true` (1 API call/page).
//! - Detail lookup (`fetch_detail`) fetches `plugin.json` / `.cursor-plugin/plugin.json` from the
//!   repository's default branch plus the latest Release `.zip` asset (falling back to the branch
//!   archive ZIP), builds guided setup fields, and returns `install_kind = "github_package"`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use botseat_plugins::manifest::{
    ConnectorTransport, MAX_PACKAGE_BYTES, PluginFieldDef, PluginManifest,
};
use botseat_plugins::package_import::{ImportedPackageFormat, import_plugin_files};
use futures_util::StreamExt;
use serde_json::Value;
use url::Url;

use crate::error::{ApiError, ApiResult};
use crate::plugins::online_directory::{OnlineDirectoryApp, OnlineDirectoryField, contains_cjk};

pub const DEFAULT_GITHUB_API_URL: &str = "https://api.github.com";
pub const DEFAULT_GITHUB_RAW_URL: &str = "https://raw.githubusercontent.com";
pub const DEFAULT_GITHUB_ARCHIVE_URL: &str = "https://codeload.github.com";
pub const DEFAULT_GITHUB_PLUGIN_TOPIC: &str = "botseat-plugin";

const CACHE_TTL: Duration = Duration::from_secs(300);
const CACHE_MAX_ENTRIES: usize = 64;
const ID_PREFIX: &str = "github:";

#[derive(Debug, Clone)]
pub(crate) struct GitHubCommunityPage {
    pub items: Vec<OnlineDirectoryApp>,
    pub has_more: bool,
}

#[derive(Debug, Clone)]
struct CachedPage {
    fetched_at: Instant,
    page: GitHubCommunityPage,
}

fn cache() -> &'static Mutex<HashMap<String, CachedPage>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedPage>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn api_base_url() -> String {
    std::env::var("BOTSEAT_GITHUB_API_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_API_URL.to_owned())
}

pub(crate) fn raw_base_url() -> String {
    std::env::var("BOTSEAT_GITHUB_RAW_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_RAW_URL.to_owned())
}

pub(crate) fn archive_base_url() -> String {
    std::env::var("BOTSEAT_GITHUB_ARCHIVE_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_ARCHIVE_URL.to_owned())
}

pub(crate) fn plugin_topic() -> String {
    std::env::var("BOTSEAT_GITHUB_PLUGIN_TOPIC")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_PLUGIN_TOPIC.to_owned())
}

/// Skip live GitHub calls during offline ephemeral PG tests unless `BOTSEAT_GITHUB_API_URL` is
/// explicitly pointed at a local mock server (or `BOTSEAT_GITHUB_ALLOW_LIVE_IN_TESTS=1`).
pub(crate) fn is_enabled_for_runtime() -> bool {
    if std::env::var("BOTSEAT_TEST_DB_EPHEMERAL").as_deref() == Ok("1")
        && std::env::var("BOTSEAT_GITHUB_API_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .is_none()
        && std::env::var("BOTSEAT_GITHUB_ALLOW_LIVE_IN_TESTS").as_deref() != Ok("1")
    {
        return false;
    }
    true
}

fn github_token() -> Option<String> {
    std::env::var("BOTSEAT_GITHUB_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn http_client(timeout_secs: u64) -> ApiResult<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent("BotSeat-PluginMarketplace/1.0")
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .map_err(|e| ApiError::unavailable("online_directory_client_error", e.to_string()))
}

fn apply_github_headers(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    let req = req
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(tok) = github_token() {
        req.bearer_auth(tok)
    } else {
        req
    }
}

fn validate_owner_repo(raw: &str) -> ApiResult<(String, String)> {
    let trimmed = raw.trim().trim_matches('/');
    let mut parts = trimmed.split('/');
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    if parts.next().is_some() || owner.is_empty() || repo.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_github_repo",
            "GitHub plugin ID must be formatted as 'github:<owner>/<repo>'",
        ));
    }
    let valid_seg = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if !valid_seg(owner) || !valid_seg(repo) {
        return Err(ApiError::bad_request(
            "invalid_github_repo",
            format!("Invalid GitHub repository identifier '{trimmed}'"),
        ));
    }
    Ok((owner.to_owned(), repo.to_owned()))
}

fn build_search_query(q: Option<&str>, topic: &str) -> String {
    let mut query = format!("topic:{topic} archived:false");
    if let Some(raw) = q {
        let cleaned: String = raw
            .split_whitespace()
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !cleaned.is_empty() {
            query.push(' ');
            query.push_str(&cleaned);
        }
    }
    query
}

/// Search/browse public GitHub repositories tagged with `botseat-plugin`. `page` is 1-based.
pub(crate) async fn fetch_list(
    q: Option<&str>,
    page: u32,
    page_size: usize,
) -> ApiResult<GitHubCommunityPage> {
    if !is_enabled_for_runtime() {
        return Ok(GitHubCommunityPage {
            items: Vec::new(),
            has_more: false,
        });
    }
    let base = api_base_url();
    let topic = plugin_topic();
    let per_page = page_size.clamp(1, 30);
    let cache_key = format!("{base}|{topic}|q={}|p={page}|s={per_page}", q.unwrap_or(""));

    if let Ok(guard) = cache().lock()
        && let Some(hit) = guard.get(&cache_key)
        && hit.fetched_at.elapsed() < CACHE_TTL
    {
        return Ok(hit.page.clone());
    }

    let search_q = build_search_query(q, &topic);
    let url = format!("{base}/search/repositories");
    let resp = apply_github_headers(http_client(12)?.get(&url))
        .query(&[
            ("q", search_q.as_str()),
            ("sort", "updated"),
            ("order", "desc"),
            ("per_page", &per_page.to_string()),
            ("page", &page.to_string()),
        ])
        .send()
        .await
        .map_err(|e| {
            ApiError::unavailable(
                "github_marketplace_unreachable",
                format!("Failed contacting GitHub community plugin search: {e}"),
            )
        })?;

    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "github_marketplace_upstream_error",
            format!("GitHub plugin search returned HTTP {}", resp.status()),
        ));
    }

    let body: Value = resp.json().await.map_err(|e| {
        ApiError::unavailable(
            "github_marketplace_invalid_json",
            format!("Invalid JSON from GitHub plugin search: {e}"),
        )
    })?;

    let total_count = body.get("total_count").and_then(Value::as_u64).unwrap_or(0);
    let raw_items = body
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut items = Vec::new();
    for repo in &raw_items {
        if repo.get("archived").and_then(Value::as_bool) == Some(true)
            || repo.get("disabled").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let Some(full_name) = repo.get("full_name").and_then(Value::as_str) else {
            continue;
        };
        let Ok((owner, repo_name)) = validate_owner_repo(full_name) else {
            continue;
        };
        let desc = repo
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Community plugin by @{owner}"));
        let desc_zh = if contains_cjk(&desc) {
            Some(desc.clone())
        } else {
            Some(format!(
                "由 GitHub 开发者 @{owner} 发布的社区插件（{desc}）"
            ))
        };
        let html_url = repo
            .get("html_url")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("https://github.com/{owner}/{repo_name}"));
        let homepage = repo
            .get("homepage")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
            .map(str::to_owned);
        let icon_url = repo
            .get("owner")
            .and_then(|o| o.get("avatar_url"))
            .and_then(Value::as_str)
            .map(str::to_owned);

        items.push(OnlineDirectoryApp {
            id: format!("{ID_PREFIX}{owner}/{repo_name}"),
            source: "github_community".to_owned(),
            title: repo_name.clone(),
            title_zh: None,
            description: desc,
            description_zh: desc_zh,
            version: String::new(),
            icon_url,
            website_url: homepage.or_else(|| Some(html_url.clone())),
            repository_url: Some(html_url),
            install_kind: "github_package".to_owned(),
            endpoint_url: None,
            package_command: None,
            package_args: Vec::new(),
            package_url: None,
            requires_local_confirm: false,
            app_slug: Some(format!("{owner}/{repo_name}")),
            fields: Vec::new(),
            installed: false,
            needs_detail: true,
        });
    }

    let fetched_so_far = (page as u64).saturating_mul(per_page as u64);
    let has_more = !raw_items.is_empty() && fetched_so_far < total_count && fetched_so_far < 1000;
    let parsed = GitHubCommunityPage { items, has_more };

    if let Ok(mut guard) = cache().lock() {
        if guard.len() >= CACHE_MAX_ENTRIES {
            guard.clear();
        }
        guard.insert(
            cache_key,
            CachedPage {
                fetched_at: Instant::now(),
                page: parsed.clone(),
            },
        );
    }

    Ok(parsed)
}

/// Count public GitHub repositories tagged with `botseat-plugin`.
pub(crate) async fn fetch_total() -> ApiResult<u64> {
    if !is_enabled_for_runtime() {
        return Ok(0);
    }
    let base = api_base_url();
    let topic = plugin_topic();
    let search_q = build_search_query(None, &topic);
    let resp = apply_github_headers(http_client(12)?.get(format!("{base}/search/repositories")))
        .query(&[("q", search_q.as_str()), ("per_page", "1"), ("page", "1")])
        .send()
        .await
        .map_err(|e| {
            ApiError::unavailable(
                "github_marketplace_unreachable",
                format!("Failed counting GitHub community plugins: {e}"),
            )
        })?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "github_marketplace_upstream_error",
            format!("GitHub plugin count returned HTTP {}", resp.status()),
        ));
    }
    let body: Value = resp.json().await.map_err(|e| {
        ApiError::unavailable(
            "github_marketplace_invalid_json",
            format!("Invalid JSON from GitHub plugin count: {e}"),
        )
    })?;
    Ok(body.get("total_count").and_then(Value::as_u64).unwrap_or(0))
}

async fn fetch_optional_text(client: &reqwest::Client, url: &str) -> Option<String> {
    let resp = apply_github_headers(client.get(url)).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.text().await.ok()
}

/// Resolve a `github:<owner>/<repo>` card by reading the repository's `plugin.json` (or
/// `.cursor-plugin/plugin.json`) and choosing the latest Release `.zip` asset or branch archive.
pub(crate) async fn fetch_detail(raw_owner_repo: &str) -> ApiResult<OnlineDirectoryApp> {
    let (owner, repo_name) = validate_owner_repo(raw_owner_repo)?;
    let api_base = api_base_url();
    let raw_base = raw_base_url();
    let archive_base = archive_base_url();
    let client = http_client(15)?;

    let repo_resp =
        apply_github_headers(client.get(format!("{api_base}/repos/{owner}/{repo_name}")))
            .send()
            .await
            .map_err(|e| {
                ApiError::unavailable(
                    "github_marketplace_unreachable",
                    format!("Failed reading GitHub repository '{owner}/{repo_name}': {e}"),
                )
            })?;
    if !repo_resp.status().is_success() {
        return Err(ApiError::unavailable(
            "github_marketplace_upstream_error",
            format!(
                "GitHub repository '{owner}/{repo_name}' returned HTTP {}",
                repo_resp.status()
            ),
        ));
    }
    let repo_meta: Value = repo_resp.json().await.map_err(|e| {
        ApiError::unavailable(
            "github_marketplace_invalid_json",
            format!("Invalid repository JSON for '{owner}/{repo_name}': {e}"),
        )
    })?;

    let default_branch = repo_meta
        .get("default_branch")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("main")
        .to_owned();
    let html_url = repo_meta
        .get("html_url")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("https://github.com/{owner}/{repo_name}"));
    let homepage = repo_meta
        .get("homepage")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        .map(str::to_owned);
    let repo_desc = repo_meta
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Community plugin by @{owner}"));
    let avatar_url = repo_meta
        .get("owner")
        .and_then(|o| o.get("avatar_url"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    // 1. Resolve manifest (`plugin.json` preferred, `.cursor-plugin/plugin.json` fallback)
    let native_raw = fetch_optional_text(
        &client,
        &format!("{raw_base}/{owner}/{repo_name}/{default_branch}/plugin.json"),
    )
    .await;

    let parsed_manifest: Option<PluginManifest> = if let Some(ref raw_json) = native_raw {
        serde_json::from_str::<PluginManifest>(raw_json).ok()
    } else if let Some(cursor_raw) = fetch_optional_text(
        &client,
        &format!("{raw_base}/{owner}/{repo_name}/{default_branch}/.cursor-plugin/plugin.json"),
    )
    .await
    {
        let mut files = BTreeMap::new();
        files.insert(
            ".cursor-plugin/plugin.json".to_owned(),
            cursor_raw.into_bytes(),
        );
        if let Some(mcp_raw) = fetch_optional_text(
            &client,
            &format!("{raw_base}/{owner}/{repo_name}/{default_branch}/mcp.json"),
        )
        .await
        {
            files.insert("mcp.json".to_owned(), mcp_raw.into_bytes());
        }
        import_plugin_files(files, &BTreeSet::new())
            .ok()
            .filter(|imp| {
                imp.format != ImportedPackageFormat::Botseat || !imp.manifest.key.is_empty()
            })
            .map(|imp| imp.manifest)
    } else {
        None
    };

    let Some(manifest) = parsed_manifest else {
        return Ok(OnlineDirectoryApp {
            id: format!("{ID_PREFIX}{owner}/{repo_name}"),
            source: "github_community".to_owned(),
            title: repo_name.clone(),
            title_zh: None,
            description: format!(
                "{repo_desc} (Missing root plugin.json or .cursor-plugin/plugin.json)"
            ),
            description_zh: Some(format!(
                "{repo_desc}（仓库根目录未找到有效的 plugin.json 或 .cursor-plugin/plugin.json）"
            )),
            version: String::new(),
            icon_url: avatar_url,
            website_url: homepage.or_else(|| Some(html_url.clone())),
            repository_url: Some(html_url),
            install_kind: "unsupported".to_owned(),
            endpoint_url: None,
            package_command: None,
            package_args: Vec::new(),
            package_url: None,
            requires_local_confirm: false,
            app_slug: Some(format!("{owner}/{repo_name}")),
            fields: Vec::new(),
            installed: false,
            needs_detail: false,
        });
    };

    // 2. Prefer latest GitHub Release `.zip` asset; fallback to branch archive ZIP
    let release_zip = resolve_latest_release_zip(&client, &api_base, &owner, &repo_name).await;
    let package_url = release_zip.unwrap_or_else(|| {
        format!("{archive_base}/{owner}/{repo_name}/zip/refs/heads/{default_branch}")
    });

    let first_conn = manifest.connections.first();
    let requires_local_confirm = manifest
        .connections
        .iter()
        .any(|c| c.transport == ConnectorTransport::Stdio);
    let endpoint_url = first_conn
        .filter(|c| c.transport == ConnectorTransport::Http)
        .and_then(|c| c.endpoint.clone());
    let package_command = first_conn
        .filter(|c| c.transport == ConnectorTransport::Stdio)
        .and_then(|c| c.command.clone());
    let package_args = first_conn
        .filter(|c| c.transport == ConnectorTransport::Stdio)
        .map(|c| c.args.clone())
        .unwrap_or_default();

    let fields = collect_setup_fields(&manifest);

    Ok(OnlineDirectoryApp {
        id: format!("{ID_PREFIX}{owner}/{repo_name}"),
        source: "github_community".to_owned(),
        title: if manifest.name.en.trim().is_empty() {
            repo_name
        } else {
            manifest.name.en.clone()
        },
        title_zh: manifest.name.zh_cn.clone(),
        description: if manifest.description.en.trim().is_empty() {
            repo_desc
        } else {
            manifest.description.en.clone()
        },
        description_zh: manifest.description.zh_cn.clone(),
        version: manifest.version.clone(),
        icon_url: manifest.icon_data_url.clone().or(avatar_url),
        website_url: homepage.or_else(|| Some(html_url.clone())),
        repository_url: Some(html_url),
        install_kind: "github_package".to_owned(),
        endpoint_url,
        package_command,
        package_args,
        package_url: Some(package_url),
        requires_local_confirm,
        app_slug: Some(manifest.key),
        fields,
        installed: false,
        needs_detail: false,
    })
}

async fn resolve_latest_release_zip(
    client: &reqwest::Client,
    api_base: &str,
    owner: &str,
    repo_name: &str,
) -> Option<String> {
    let resp = apply_github_headers(client.get(format!(
        "{api_base}/repos/{owner}/{repo_name}/releases/latest"
    )))
    .send()
    .await
    .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: Value = resp.json().await.ok()?;
    let assets = body.get("assets")?.as_array()?;
    for asset in assets {
        let name = asset.get("name").and_then(Value::as_str).unwrap_or("");
        if name.to_ascii_lowercase().ends_with(".zip")
            && let Some(url) = asset
                .get("browser_download_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        {
            return Some(url.to_owned());
        }
    }
    None
}

fn collect_setup_fields(manifest: &PluginManifest) -> Vec<OnlineDirectoryField> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut push_field = |f: &PluginFieldDef| {
        if !seen.insert(f.name.clone()) {
            return;
        }
        let default_value = if f.secret {
            None
        } else {
            f.default.as_ref().and_then(|v| match v {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                Value::Bool(b) => Some(b.to_string()),
                _ => None,
            })
        };
        out.push(OnlineDirectoryField {
            key: f.name.clone(),
            label: f.label.clone().unwrap_or_else(|| f.name.clone()),
            description: f.description.clone(),
            target: "env".to_owned(),
            header_name: Some(f.name.clone()),
            value_template: None,
            required: f.required,
            secret: f.secret,
            default_value,
        });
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

/// Download a GitHub plugin ZIP archive with HTTPS validation (or configured local test archive
/// origin) and streaming `MAX_PACKAGE_BYTES` (20 MiB) protection.
pub(crate) async fn download_package_zip(raw_url: &str) -> ApiResult<Vec<u8>> {
    let parsed = Url::parse(raw_url).map_err(|e| {
        ApiError::bad_request(
            "invalid_package_url",
            format!("Invalid GitHub plugin package URL: {e}"),
        )
    })?;
    let test_archive_origin = std::env::var("BOTSEAT_GITHUB_ARCHIVE_URL")
        .ok()
        .and_then(|u| Url::parse(&u).ok())
        .map(|u| u.origin());
    let is_https = parsed.scheme() == "https";
    let matches_test_override =
        parsed.scheme() == "http" && test_archive_origin.as_ref() == Some(&parsed.origin());
    if !is_https && !matches_test_override {
        return Err(ApiError::bad_request(
            "invalid_package_url",
            "GitHub plugin package URL must use https://",
        ));
    }

    let client = http_client(30)?;
    let resp = apply_github_headers(client.get(parsed))
        .send()
        .await
        .map_err(|e| {
            ApiError::unavailable(
                "github_package_download_failed",
                format!("Failed downloading GitHub plugin package: {e}"),
            )
        })?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "github_package_download_failed",
            format!(
                "GitHub plugin package download returned HTTP {}",
                resp.status()
            ),
        ));
    }
    if let Some(len) = resp.content_length()
        && len as usize > MAX_PACKAGE_BYTES
    {
        return Err(ApiError::bad_request(
            "package_too_large",
            format!("Plugin package exceeds maximum {MAX_PACKAGE_BYTES} bytes"),
        ));
    }

    let mut bytes = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| {
            ApiError::unavailable(
                "github_package_download_failed",
                format!("Failed reading GitHub plugin package stream: {e}"),
            )
        })?;
        if bytes.len().saturating_add(chunk.len()) > MAX_PACKAGE_BYTES {
            return Err(ApiError::bad_request(
                "package_too_large",
                format!("Plugin package exceeds maximum {MAX_PACKAGE_BYTES} bytes"),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
