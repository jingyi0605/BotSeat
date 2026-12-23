//! ModelScope (魔搭) MCP marketplace source for the online app market.
//!
//! The official open MCP Registry only indexes English metadata, so Chinese keywords such as
//! "思源" or "高德" never match there. ModelScope's public OpenAPI is credential-free, searches
//! Chinese names and ships `locales.zh` text:
//!
//! * `PUT  {base}`      — paged search (`search`, `page_number`, `page_size`), light cards only.
//! * `GET  {base}/{id}` — detail with `server_config` (command/args/env or remote url) and a
//!   Chinese-described `env_schema`, from which the guided install form is generated.
//!
//! List cards are flagged `needs_detail` because the install recipe only exists in the detail.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::plugins::online_directory::{
    OnlineDirectoryApp, OnlineDirectoryField, contains_cjk, prettify_field_label,
    prettify_registry_name,
};

pub const DEFAULT_MODELSCOPE_URL: &str = "https://www.modelscope.cn/openapi/v1/mcp/servers";
const CACHE_TTL: Duration = Duration::from_secs(300);
const CACHE_MAX_ENTRIES: usize = 64;
const ID_PREFIX: &str = "modelscope:";

/// Keep `@scope/name` readable in the request path while escaping everything unsafe.
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'@')
    .remove(b'-')
    .remove(b'_')
    .remove(b'.');

#[derive(Debug, Clone)]
pub(crate) struct ModelScopePage {
    pub items: Vec<OnlineDirectoryApp>,
    pub has_more: bool,
}

#[derive(Debug, Clone)]
struct CachedPage {
    fetched_at: Instant,
    page: ModelScopePage,
}

fn cache() -> &'static Mutex<HashMap<String, CachedPage>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedPage>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn base_url() -> String {
    std::env::var("BOTSEAT_MODELSCOPE_API_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MODELSCOPE_URL.to_owned())
}

fn http_client() -> ApiResult<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .user_agent("BotSeat-OnlineDirectory/1.0")
        .build()
        .map_err(|e| ApiError::unavailable("online_directory_client_error", e.to_string()))
}

/// Search / browse ModelScope MCP servers. `page` is 1-based.
pub(crate) async fn fetch_list(
    q: Option<&str>,
    page: u32,
    page_size: usize,
) -> ApiResult<ModelScopePage> {
    let base = base_url();
    let cache_key = format!("{base}|q={}|p={page}|s={page_size}", q.unwrap_or(""));
    if let Ok(guard) = cache().lock()
        && let Some(hit) = guard.get(&cache_key)
        && hit.fetched_at.elapsed() < CACHE_TTL
    {
        return Ok(hit.page.clone());
    }

    let resp = http_client()?
        .put(&base)
        .json(&json!({
            "filter": {},
            "page_number": page,
            "page_size": page_size,
            "search": q.unwrap_or(""),
        }))
        .send()
        .await
        .map_err(|e| {
            ApiError::unavailable(
                "modelscope_unreachable",
                format!("Failed contacting ModelScope MCP directory: {e}"),
            )
        })?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "modelscope_upstream_error",
            format!("ModelScope MCP directory returned HTTP {}", resp.status()),
        ));
    }
    let body: Value = resp.json().await.map_err(|e| {
        ApiError::unavailable(
            "modelscope_invalid_json",
            format!("Invalid JSON from ModelScope MCP directory: {e}"),
        )
    })?;

    let parsed = parse_list_response(&body, page, page_size);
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

/// Total number of MCP servers ModelScope lists (a one-item page is enough to read `total_count`).
pub(crate) async fn fetch_total() -> ApiResult<u64> {
    let resp = http_client()?
        .put(base_url())
        .json(&json!({ "filter": {}, "page_number": 1, "page_size": 1, "search": "" }))
        .send()
        .await
        .map_err(|e| {
            ApiError::unavailable(
                "modelscope_unreachable",
                format!("Failed contacting ModelScope MCP directory: {e}"),
            )
        })?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "modelscope_upstream_error",
            format!("ModelScope MCP directory returned HTTP {}", resp.status()),
        ));
    }
    let body: Value = resp.json().await.map_err(|e| {
        ApiError::unavailable(
            "modelscope_invalid_json",
            format!("Invalid JSON from ModelScope MCP directory: {e}"),
        )
    })?;
    parse_total(&body).ok_or_else(|| {
        ApiError::unavailable(
            "modelscope_invalid_json",
            "ModelScope MCP directory response has no total_count",
        )
    })
}

fn parse_total(body: &Value) -> Option<u64> {
    body.get("data")
        .unwrap_or(body)
        .get("total_count")
        .and_then(Value::as_u64)
}

/// Fetch one server's detail and resolve its install recipe. `raw_id` has no `modelscope:` prefix.
pub(crate) async fn fetch_detail(raw_id: &str) -> ApiResult<OnlineDirectoryApp> {
    let raw_id = raw_id.trim();
    let segments: Vec<&str> = raw_id.split('/').collect();
    if raw_id.is_empty()
        || segments
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == "..")
    {
        return Err(ApiError::bad_request(
            "invalid_online_app",
            "Invalid ModelScope app id",
        ));
    }
    let path = segments
        .iter()
        .map(|s| utf8_percent_encode(s, PATH_SEGMENT).to_string())
        .collect::<Vec<_>>()
        .join("/");
    let url = format!("{}/{}", base_url(), path);

    let resp = http_client()?.get(&url).send().await.map_err(|e| {
        ApiError::unavailable(
            "modelscope_unreachable",
            format!("Failed contacting ModelScope MCP directory: {e}"),
        )
    })?;
    if !resp.status().is_success() {
        return Err(ApiError::unavailable(
            "modelscope_upstream_error",
            format!("ModelScope MCP detail returned HTTP {}", resp.status()),
        ));
    }
    let body: Value = resp.json().await.map_err(|e| {
        ApiError::unavailable(
            "modelscope_invalid_json",
            format!("Invalid JSON from ModelScope MCP detail: {e}"),
        )
    })?;
    let data = body.get("data").unwrap_or(&body);
    normalize_detail(data).ok_or_else(|| {
        ApiError::unavailable(
            "modelscope_invalid_json",
            "ModelScope MCP detail is missing an id",
        )
    })
}

fn parse_list_response(body: &Value, page: u32, page_size: usize) -> ModelScopePage {
    let data = body.get("data").unwrap_or(body);
    let total = data
        .get("total_count")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let mut seen = BTreeSet::new();
    let items: Vec<OnlineDirectoryApp> = data
        .get("mcp_server_list")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(normalize_list_item)
                .filter(|app| seen.insert(app.id.clone()))
                .collect()
        })
        .unwrap_or_default();
    let has_more = (page as u64).saturating_mul(page_size as u64) < total;
    ModelScopePage { items, has_more }
}

fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Build the display-only card shared by list items and detail responses.
fn card_from(v: &Value) -> Option<OnlineDirectoryApp> {
    let raw_id = text(v.get("id")).or_else(|| text(v.get("publisher")))?;
    let locales = v.get("locales");
    let zh = locales.and_then(|l| l.get("zh"));
    let en = locales.and_then(|l| l.get("en"));

    let name = text(v.get("name"));
    let chinese_name = text(v.get("chinese_name"));
    let title = text(en.and_then(|e| e.get("name")))
        .or_else(|| name.clone().filter(|n| !contains_cjk(n)))
        .unwrap_or_else(|| prettify_registry_name(&raw_id));
    let title_zh = text(zh.and_then(|z| z.get("name"))).or(chinese_name);

    let plain_desc = text(v.get("description"));
    let description_zh = text(zh.and_then(|z| z.get("description")))
        .or_else(|| plain_desc.clone().filter(|d| contains_cjk(d)));
    let description = text(en.and_then(|e| e.get("description")))
        .or_else(|| plain_desc.filter(|d| !contains_cjk(d)))
        .unwrap_or_else(|| "MCP app from the ModelScope community".to_owned());
    let description_zh = description_zh.or_else(|| Some("魔搭社区收录的 MCP 应用。".to_owned()));

    let icon_url = text(v.get("logo_url")).filter(|u| u.starts_with("https://"));
    let repository_url = text(v.get("source_url")).filter(|u| u.starts_with("http"));

    Some(OnlineDirectoryApp {
        id: format!("{ID_PREFIX}{raw_id}"),
        source: "modelscope".to_owned(),
        title,
        title_zh,
        description,
        description_zh,
        version: "1.0.0".to_owned(),
        icon_url,
        website_url: Some(format!("https://www.modelscope.cn/mcp/servers/{raw_id}")),
        repository_url,
        // Provisional: the real kind / fields are resolved from the detail endpoint.
        install_kind: "local_package".to_owned(),
        endpoint_url: None,
        package_command: None,
        package_args: Vec::new(),
        app_slug: None,
        fields: Vec::new(),
        installed: false,
        needs_detail: true,
    })
}

fn normalize_list_item(v: &Value) -> Option<OnlineDirectoryApp> {
    card_from(v)
}

fn looks_like_placeholder(value: &str) -> bool {
    let v = value.trim().to_ascii_lowercase();
    v.is_empty()
        || [
            "your",
            "<",
            "xxx",
            "${",
            "{{",
            "replace",
            "placeholder",
            "token-here",
        ]
        .iter()
        .any(|marker| v.contains(marker))
}

fn is_secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    ["key", "token", "secret", "password", "authorization"]
        .iter()
        .any(|m| n.contains(m))
}

fn normalize_detail(v: &Value) -> Option<OnlineDirectoryApp> {
    let mut app = card_from(v)?;
    app.needs_detail = false;

    let env_schema = v.get("env_schema");
    let configs: Vec<&Value> = match v.get("server_config") {
        Some(Value::Array(arr)) => arr.iter().collect(),
        Some(obj @ Value::Object(_)) => vec![obj],
        _ => Vec::new(),
    };
    let servers: Vec<(&Value, &Value)> = configs
        .iter()
        .filter_map(|cfg| {
            cfg.get("mcpServers")
                .and_then(Value::as_object)
                .map(|m| (*cfg, m))
        })
        .flat_map(|(cfg, m)| m.values().map(move |srv| (cfg, srv)))
        .collect();

    // Prefer a remote endpoint (no runtime needed), then an npx/uvx stdio package.
    let remote = servers.iter().find_map(|(_, srv)| {
        text(srv.get("url"))
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .map(|url| (url, *srv))
    });
    if let Some((url, srv)) = remote {
        let fields = remote_header_fields(srv);
        app.install_kind = if fields.is_empty() {
            "remote_free"
        } else {
            "remote_key"
        }
        .to_owned();
        app.endpoint_url = Some(url);
        app.fields = fields;
        return Some(app);
    }

    let local = servers.iter().find_map(|(cfg, srv)| {
        let command = text(srv.get("command"))?;
        if !matches!(command.as_str(), "npx" | "uvx") {
            return None;
        }
        let args: Vec<String> = srv
            .get("args")
            .and_then(Value::as_array)?
            .iter()
            .filter_map(|a| a.as_str().map(str::to_owned))
            .collect();
        (!args.is_empty()).then_some((command, args, *cfg, *srv))
    });
    if let Some((command, args, cfg, srv)) = local {
        app.install_kind = "local_package".to_owned();
        app.package_command = Some(command);
        app.package_args = args;
        app.fields = local_env_fields(srv, cfg, env_schema);
        return Some(app);
    }

    // No recipe BotSeat can run (other runtimes, docker, hosted-only, ...).
    app.install_kind = "unsupported".to_owned();
    Some(app)
}

fn remote_header_fields(srv: &Value) -> Vec<OnlineDirectoryField> {
    let Some(headers) = srv.get("headers").and_then(Value::as_object) else {
        return Vec::new();
    };
    headers
        .iter()
        .filter(|(name, _)| {
            !matches!(
                name.to_ascii_lowercase().as_str(),
                "content-type" | "accept" | "user-agent"
            )
        })
        .map(|(name, value)| {
            let raw = value.as_str().unwrap_or_default().trim();
            let is_bearer = raw.to_ascii_lowercase().starts_with("bearer ");
            let has_placeholder = raw.contains('{') && raw.contains('}');
            let value_template = if has_placeholder {
                Some(raw.to_owned())
            } else if is_bearer || (name.eq_ignore_ascii_case("authorization") && !raw.is_empty()) {
                Some("Bearer {token}".to_owned())
            } else {
                None
            };
            let secret = is_secret_name(name);
            let default_value =
                (!secret && !looks_like_placeholder(raw) && value_template.is_none())
                    .then(|| raw.to_owned());
            OnlineDirectoryField {
                key: format!("header:{name}"),
                label: prettify_field_label(name),
                description: None,
                target: "header".to_owned(),
                header_name: Some(name.clone()),
                value_template,
                required: default_value.is_none(),
                secret,
                default_value,
            }
        })
        .collect()
}

fn local_env_fields(
    srv: &Value,
    cfg: &Value,
    env_schema: Option<&Value>,
) -> Vec<OnlineDirectoryField> {
    let env = srv.get("env").and_then(Value::as_object);
    let props = env_schema
        .and_then(|s| s.get("properties"))
        .and_then(Value::as_object);
    let required_set: BTreeSet<&str> = env_schema
        .and_then(|s| s.get("required"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let params = cfg.get("parameters").and_then(Value::as_object);

    let mut names: Vec<String> = Vec::new();
    for key in env
        .into_iter()
        .flat_map(|m| m.keys())
        .chain(props.into_iter().flat_map(|m| m.keys()))
    {
        if !names.contains(key) {
            names.push(key.clone());
        }
    }

    names
        .into_iter()
        .map(|name| {
            let schema_desc = text(
                props
                    .and_then(|p| p.get(&name))
                    .and_then(|p| p.get("description")),
            );
            let param = params.and_then(|p| p.get(&format!("env_{name}")));
            let description =
                schema_desc.or_else(|| text(param.and_then(|p| p.get("description"))));
            let configured = env
                .and_then(|m| m.get(&name))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let secret = is_secret_name(&name);
            let required = required_set.contains(name.as_str())
                || param
                    .and_then(|p| p.get("required"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                || (env_schema.is_none() && looks_like_placeholder(configured));
            let default_value =
                (!secret && !looks_like_placeholder(configured)).then(|| configured.to_owned());
            OnlineDirectoryField {
                key: format!("env:{name}"),
                label: prettify_field_label(&name),
                description,
                target: "env".to_owned(),
                header_name: Some(name),
                value_template: None,
                required,
                secret,
                default_value,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed from a real `PUT /openapi/v1/mcp/servers` response (search = "notion").
    fn list_fixture() -> Value {
        json!({
            "success": true,
            "data": {
                "total_count": 40,
                "mcp_server_list": [
                    {
                        "id": "@suekou/mcp-notion-server",
                        "name": "Notion MCP",
                        "chinese_name": "Notion MCP",
                        "description": "用于Notion API的MCP服务器",
                        "logo_url": "",
                        "locales": {
                            "zh": { "name": "Notion MCP", "description": "用于Notion API的MCP服务器，使Claude能够与Notion工作区进行交互。" },
                            "en": { "name": "mcp-notion-server", "description": "MCP Server for the Notion API." }
                        }
                    },
                    {
                        "id": "ZHiZhi01/SiYuanMCPServer",
                        "name": "思源笔记MCP",
                        "chinese_name": "思源笔记MCP",
                        "description": "一个为思源笔记提供的模型上下文协议（MCP）服务器",
                        "logo_url": "https://resources.modelscope.cn/logo.png"
                    },
                    { "id": "@smithery/smithery-notion", "name": "", "chinese_name": "", "description": "" },
                    { "id": "@suekou/mcp-notion-server", "name": "duplicate" },
                    { "name": "no id" }
                ]
            }
        })
    }

    #[test]
    fn list_cards_prefer_chinese_locale_and_flag_needs_detail() {
        let page = parse_list_response(&list_fixture(), 1, 10);
        assert_eq!(
            page.items.len(),
            3,
            "dedupes ids and drops entries without one"
        );
        assert!(page.has_more, "1 * 10 < 40");

        let notion = &page.items[0];
        assert_eq!(notion.id, "modelscope:@suekou/mcp-notion-server");
        assert_eq!(notion.source, "modelscope");
        assert_eq!(notion.title, "mcp-notion-server");
        assert_eq!(notion.title_zh.as_deref(), Some("Notion MCP"));
        assert_eq!(notion.description, "MCP Server for the Notion API.");
        assert!(notion.description_zh.as_deref().unwrap().contains("工作区"));
        assert!(notion.needs_detail);
        assert_eq!(
            notion.website_url.as_deref(),
            Some("https://www.modelscope.cn/mcp/servers/@suekou/mcp-notion-server")
        );
        assert!(notion.icon_url.is_none(), "empty logo is dropped");

        // Chinese-only upstream (no `locales`) keeps the Chinese text as zh and does not
        // pretend it is the English description.
        let siyuan = &page.items[1];
        assert_eq!(siyuan.title_zh.as_deref(), Some("思源笔记MCP"));
        assert!(
            siyuan
                .description_zh
                .as_deref()
                .unwrap()
                .contains("思源笔记")
        );
        assert_eq!(siyuan.description, "MCP app from the ModelScope community");
        assert!(siyuan.icon_url.is_some());

        // Fully empty upstream metadata still yields a usable card.
        let bare = &page.items[2];
        assert_eq!(bare.title, "Smithery Notion");
        assert!(bare.description_zh.is_some());
    }

    #[test]
    fn parse_total_reads_total_count_with_or_without_data_envelope() {
        assert_eq!(
            parse_total(&json!({ "data": { "total_count": 13623 } })),
            Some(13623)
        );
        assert_eq!(parse_total(&json!({ "total_count": 7 })), Some(7));
        assert_eq!(parse_total(&json!({ "data": {} })), None);
    }

    #[test]
    fn list_has_more_reflects_total_count() {
        let body = json!({ "data": { "total_count": 20, "mcp_server_list": [] } });
        assert!(parse_list_response(&body, 1, 10).has_more);
        assert!(!parse_list_response(&body, 2, 10).has_more);
        assert!(!parse_list_response(&json!({}), 1, 10).has_more);
    }

    /// Trimmed from the real detail of `@amap/amap-maps` (stdio npx with one required key).
    fn amap_detail() -> Value {
        json!({
            "id": "@amap/amap-maps",
            "name": "高德地图",
            "chinese_name": "高德地图",
            "description": "高德地图是一个支持任何MCP协议客户端的服务器",
            "source_url": "https://github.com/amap/amap-maps-mcp-server",
            "server_config": [{
                "mcpServers": { "amap-maps": {
                    "args": ["-y", "@amap/amap-maps-mcp-server"],
                    "command": "npx",
                    "env": { "AMAP_MAPS_API_KEY": "" }
                }},
                "parameters": { "env_AMAP_MAPS_API_KEY": {
                    "description": "您在高德官网上申请的key", "in": "env",
                    "name": "AMAP_MAPS_API_KEY", "required": true, "schema": { "type": "string" }
                }},
                "transport": "stdio"
            }],
            "env_schema": {
                "properties": { "AMAP_MAPS_API_KEY": { "description": "您在高德官网上申请的key", "type": "string" } },
                "required": ["AMAP_MAPS_API_KEY"],
                "type": "object"
            }
        })
    }

    #[test]
    fn detail_resolves_npx_package_with_chinese_env_help() {
        let app = normalize_detail(&amap_detail()).unwrap();
        assert!(!app.needs_detail);
        assert_eq!(app.install_kind, "local_package");
        assert_eq!(app.package_command.as_deref(), Some("npx"));
        assert_eq!(app.package_args, vec!["-y", "@amap/amap-maps-mcp-server"]);
        assert_eq!(
            app.repository_url.as_deref(),
            Some("https://github.com/amap/amap-maps-mcp-server")
        );
        assert_eq!(app.fields.len(), 1);
        let f = &app.fields[0];
        assert_eq!(f.key, "env:AMAP_MAPS_API_KEY");
        assert_eq!(f.target, "env");
        assert_eq!(f.header_name.as_deref(), Some("AMAP_MAPS_API_KEY"));
        assert_eq!(f.description.as_deref(), Some("您在高德官网上申请的key"));
        assert!(f.required && f.secret);
        assert!(f.default_value.is_none());
    }

    #[test]
    fn detail_env_defaults_prefill_plain_values_but_never_secrets_or_placeholders() {
        let detail = json!({
            "id": "ZHiZhi01/SiYuanMCPServer",
            "name": "思源笔记MCP",
            "server_config": [{
                "mcpServers": { "siyuan-mcp": {
                    "command": "npx",
                    "args": ["-y", "siyuan-mcp@latest"],
                    "env": { "SIYUAN_HOST": "127.0.0.1", "SIYUAN_PORT": "6806", "SIYUAN_TOKEN": "your-api-token-here" }
                }}
            }],
            "env_schema": {
                "properties": {
                    "SIYUAN_HOST": { "description": "127.0.0.1" },
                    "SIYUAN_PORT": { "description": "6806" },
                    "SIYUAN_TOKEN": { "description": "your-api-token-here" }
                },
                "required": ["SIYUAN_HOST", "SIYUAN_PORT", "SIYUAN_TOKEN"]
            }
        });
        let app = normalize_detail(&detail).unwrap();
        let by_key = |k: &str| app.fields.iter().find(|f| f.key == k).unwrap();
        assert_eq!(
            by_key("env:SIYUAN_HOST").default_value.as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(
            by_key("env:SIYUAN_PORT").default_value.as_deref(),
            Some("6806")
        );
        let token = by_key("env:SIYUAN_TOKEN");
        assert!(token.secret && token.required);
        assert!(
            token.default_value.is_none(),
            "placeholder token must not be prefilled"
        );
    }

    #[test]
    fn detail_prefers_remote_endpoint_and_derives_header_fields() {
        let detail = json!({
            "id": "acme/remote",
            "name": "Remote",
            "server_config": [
                { "mcpServers": { "local": { "command": "npx", "args": ["-y", "pkg"] } } },
                { "mcpServers": { "remote": {
                    "url": "https://mcp.acme.dev/sse",
                    "headers": { "Authorization": "Bearer your-token", "Content-Type": "application/json" }
                }}}
            ]
        });
        let app = normalize_detail(&detail).unwrap();
        assert_eq!(app.install_kind, "remote_key");
        assert_eq!(
            app.endpoint_url.as_deref(),
            Some("https://mcp.acme.dev/sse")
        );
        assert_eq!(app.fields.len(), 1, "content-type is not user input");
        let f = &app.fields[0];
        assert_eq!(f.key, "header:Authorization");
        assert_eq!(f.value_template.as_deref(), Some("Bearer {token}"));
        assert!(f.required && f.secret);

        let free = json!({
            "id": "acme/free",
            "server_config": [{ "mcpServers": { "x": { "url": "http://localhost:9/mcp" } } }]
        });
        assert_eq!(normalize_detail(&free).unwrap().install_kind, "remote_free");
    }

    #[test]
    fn detail_without_runnable_recipe_is_unsupported() {
        let detail = json!({
            "id": "acme/py",
            "server_config": [{ "mcpServers": { "py": { "command": "python", "args": ["-m", "srv"] } } }]
        });
        let app = normalize_detail(&detail).unwrap();
        assert_eq!(app.install_kind, "unsupported");
        assert!(app.package_command.is_none() && app.fields.is_empty());
        assert!(!app.needs_detail);

        let none = json!({ "id": "acme/none", "server_config": [] });
        assert_eq!(normalize_detail(&none).unwrap().install_kind, "unsupported");
    }

    #[tokio::test]
    async fn fetch_detail_rejects_path_traversal_ids() {
        for bad in ["", "..", "a/../b", "a//b", "./x"] {
            let err = fetch_detail(bad).await.unwrap_err();
            let msg = format!("{err:?}");
            assert!(msg.contains("invalid_online_app"), "{bad:?} -> {msg}");
        }
    }

    /// Real-network acceptance check (`cargo test -p botseat-server --lib live_modelscope -- --ignored`).
    #[tokio::test]
    #[ignore = "hits the real ModelScope API"]
    async fn live_modelscope_chinese_search_and_detail() {
        let page = fetch_list(Some("思源"), 1, 10).await.expect("search");
        assert!(
            page.items
                .iter()
                .any(|a| a.title_zh.as_deref().is_some_and(|t| t.contains("思源"))),
            "expected a 思源 app, got {:?}",
            page.items.iter().map(|a| &a.title_zh).collect::<Vec<_>>()
        );
        assert!(page.items.iter().all(|a| a.needs_detail));

        let amap = fetch_detail("@amap/amap-maps").await.expect("detail");
        assert_eq!(amap.install_kind, "local_package");
        assert_eq!(amap.package_command.as_deref(), Some("npx"));
        let key = amap
            .fields
            .iter()
            .find(|f| f.key == "env:AMAP_MAPS_API_KEY")
            .expect("amap key field");
        assert!(key.required && key.secret);
        assert!(key.description.as_deref().is_some_and(contains_cjk));

        let siyuan = fetch_detail("ZHiZhi01/SiYuanMCPServer")
            .await
            .expect("siyuan");
        assert_eq!(siyuan.install_kind, "local_package");
        let host = siyuan
            .fields
            .iter()
            .find(|f| f.key == "env:SIYUAN_HOST")
            .unwrap();
        assert_eq!(host.default_value.as_deref(), Some("127.0.0.1"));
    }
}
