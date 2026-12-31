//! Real PG17 integration tests for bot-facing plugin marketplace tools:
//! - `GetPluginStats` (built-in catalog by category, installed/connection counts, online directory stats)
//! - `SearchPlugins` (empty browse of built-in catalog, English & Chinese lexical ranking, category/source/installed filters, online search)
//! - `GetPlugin` (installed, uninstalled built-in, online directory detail, conflicting alias rejection)
//! - `InstallPlugin` (real built-in lifecycle install with setup values, idempotency, unknown ID 404, online directory install)

mod common;

use std::sync::OnceLock;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::routing::{get, put};
use botseat_core::AuthMode;
use common::{TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;

fn env_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

struct EnvGuard {
    key: &'static str,
    prev: Option<String>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let prev = std::env::var(key).ok();
        unsafe {
            std::env::set_var(key, value);
        }
        Self { key, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

async fn personal_app_no_auth() -> TestApp {
    let tmp = TempDir::new().unwrap();
    let mut cfg = botseat_server::ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    TestApp::with_config(cfg, tmp).await
}

fn json_req(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn internal_tool_req(
    app: &TestApp,
    bot_id: &str,
    channel_id: Option<&str>,
    tool_name: &str,
    args: Value,
) -> Request<Body> {
    let mut payload = json!({
        "toolName": tool_name,
        "botId": bot_id,
        "runOrigin": "user",
        "arguments": args,
    });
    if let Some(cid) = channel_id {
        payload["channelId"] = json!(cid);
    }
    Request::builder()
        .method("POST")
        .uri("/api/internal/tools/call")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::AUTHORIZATION,
            format!(
                "Bearer {}",
                app.state.config.control_token.as_deref().unwrap_or("")
            ),
        )
        .body(Body::from(payload.to_string()))
        .unwrap()
}

#[tokio::test]
async fn bot_plugin_stats_search_detail_and_builtin_install_e2e() {
    let _env_guard = env_lock().lock().await;
    let app = personal_app_no_auth().await;

    let bot_resp = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({ "name": "知夏" })))
            .await,
    )
    .await;
    let bot_id = bot_resp["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_resp["dmChannelId"].as_str().unwrap().to_owned();

    // Install ONLY `email` first to reproduce the exact user scenario where previously
    // the bot could only see the installed `email` plugin and zero installable marketplace plugins.
    let email_install = app
        .send(json_req(
            "POST",
            "/api/v0/plugins/install",
            json!({ "pluginKey": "email" }),
        ))
        .await;
    assert_eq!(email_install.status(), StatusCode::CREATED);

    // 1. GetPluginStats returns full built-in counts, installed counts, connection breakdown, and online directory stats
    let stats = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "GetPluginStats",
            json!({}),
        ))
        .await,
    )
    .await;
    assert_eq!(stats["ok"], true);
    let builtin_total = stats["marketplace"]["builtinTotal"].as_u64().unwrap();
    assert!(
        builtin_total >= 30,
        "expected >= 30 built-in marketplace plugins, got {builtin_total}"
    );
    assert_eq!(stats["marketplace"]["installedFromCatalog"], 1);
    assert_eq!(
        stats["marketplace"]["availableToInstall"],
        builtin_total - 1
    );
    assert_eq!(stats["installed"]["total"], 1);
    assert_eq!(stats["installed"]["builtin"], 1);
    assert!(
        stats["marketplace"]["byCategory"]
            .as_object()
            .unwrap()
            .contains_key("storage")
    );
    assert_eq!(stats["onlineDirectory"]["enabled"], true);
    assert_eq!(stats["onlineDirectory"]["capped"], true);
    assert!(
        stats["onlineDirectory"]["total"].as_u64().unwrap() >= 100_000,
        "expected online directory floor >= 100_000, got {}",
        stats["onlineDirectory"]["total"]
    );

    // 2. SearchPlugins with empty query lists the full built-in marketplace (both installed and installable!)
    let browse = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "SearchPlugins",
            json!({}),
        ))
        .await,
    )
    .await;
    assert_eq!(browse["ok"], true);
    let browse_plugins = browse["plugins"].as_array().unwrap();
    assert_eq!(browse_plugins.len() as u64, builtin_total);
    let email_entry = browse_plugins
        .iter()
        .find(|p| p["plugin_id"] == "email")
        .expect("email present in catalog");
    assert_eq!(email_entry["installed"], true);
    let notion_entry = browse_plugins
        .iter()
        .find(|p| p["plugin_id"] == "notion")
        .expect("uninstalled built-in notion must be visible in SearchPlugins");
    assert_eq!(notion_entry["installed"], false);
    assert_eq!(notion_entry["source"], "builtin");
    assert!(
        !browse["connections"].as_array().unwrap().is_empty(),
        "owner connections summary returned alongside SearchPlugins"
    );
    assert_eq!(
        browse["stats"]["marketplace"]["builtinTotal"],
        builtin_total
    );

    // 3. Chinese keyword search (`飞书`) and generic Chinese browse query (`可用插件`)
    let zh_search = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "SearchPlugins",
            json!({ "query": "飞书" }),
        ))
        .await,
    )
    .await;
    assert_eq!(zh_search["ok"], true);
    assert_eq!(zh_search["plugins"][0]["plugin_id"], "feishu-bot");

    let generic_zh = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "SearchPlugins",
            json!({ "query": "可用插件" }),
        ))
        .await,
    )
    .await;
    assert!(
        generic_zh["plugins"].as_array().unwrap().len() >= 30,
        "generic Chinese browse phrase should list available catalog plugins"
    );

    // 4. Category filter & installed_only filter
    let storage_only = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "SearchPlugins",
            json!({ "category": "storage" }),
        ))
        .await,
    )
    .await;
    let storage_items = storage_only["plugins"].as_array().unwrap();
    assert!(!storage_items.is_empty());
    assert!(storage_items.iter().all(|p| p["category"] == "storage"));
    assert!(storage_items.iter().any(|p| p["plugin_id"] == "webdav-nas"));

    let installed_only = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "SearchPlugins",
            json!({ "installed_only": true }),
        ))
        .await,
    )
    .await;
    let installed_items = installed_only["plugins"].as_array().unwrap();
    assert_eq!(installed_items.len(), 1);
    assert_eq!(installed_items[0]["plugin_id"], "email");

    // Empty-query browse on source="pipedream" returns snapshot items cleanly
    let pipedream_browse = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "SearchPlugins",
            json!({ "source": "pipedream" }),
        ))
        .await,
    )
    .await;
    assert_eq!(pipedream_browse["ok"], true);
    assert!(
        !pipedream_browse["plugins"].as_array().unwrap().is_empty(),
        "empty-query pipedream browse must return snapshot apps"
    );

    // 5. GetPlugin on an UNINSTALLED built-in plugin + Pipedream app + conflicting alias rejection
    let notion_detail = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "GetPlugin",
            json!({ "plugin_id": "notion" }),
        ))
        .await,
    )
    .await;
    assert_eq!(notion_detail["ok"], true);
    assert_eq!(notion_detail["installed"], false);
    assert_eq!(notion_detail["source"], "builtin");
    assert_eq!(notion_detail["plugin"]["plugin_id"], "notion");
    assert!(notion_detail["setupFields"].is_array());

    let pipedream_detail = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "GetPlugin",
            json!({ "plugin_id": "pipedream:slack" }),
        ))
        .await,
    )
    .await;
    assert_eq!(pipedream_detail["ok"], true);
    assert_eq!(pipedream_detail["source"], "pipedream");
    assert_eq!(pipedream_detail["installKind"], "pipedream_oauth");

    let conflict_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "GetPlugin",
            json!({ "plugin_id": "notion", "id": "github" }),
        ))
        .await;
    assert_eq!(conflict_resp.status(), StatusCode::BAD_REQUEST);

    // 6. InstallPlugin on built-in `notion` via real lifecycle pipeline + setup values + idempotency
    let install_notion = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "InstallPlugin",
            json!({
                "plugin_id": "notion",
                "values": { "NOTION_TOKEN": "secret_notion_demo" }
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(install_notion["ok"], true);
    assert_eq!(install_notion["status"], "installed");
    assert_eq!(install_notion["alreadyInstalled"], false);
    assert!(install_notion["connectionId"].as_str().is_some());
    assert_eq!(install_notion["detail"]["installed"], true);
    assert_eq!(install_notion["detail"]["plugin_id"], "notion");
    assert_eq!(
        install_notion["detail"]["connections"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Verify GetPluginStats updated after real install
    let stats_after = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "GetPluginStats",
            json!({}),
        ))
        .await,
    )
    .await;
    assert_eq!(stats_after["installed"]["builtin"], 2);
    assert_eq!(
        stats_after["marketplace"]["availableToInstall"],
        builtin_total - 2
    );

    // Idempotent second InstallPlugin call succeeds cleanly
    let reinstall_notion = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "InstallPlugin",
            json!({ "plugin_id": "notion" }),
        ))
        .await,
    )
    .await;
    assert_eq!(reinstall_notion["ok"], true);
    assert_eq!(reinstall_notion["alreadyInstalled"], true);

    // Unknown plugin_id MUST return 404 plugin_not_found instead of creating a fake stub
    let unknown_install = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "InstallPlugin",
            json!({ "plugin_id": "totally-nonexistent-plugin-xyz" }),
        ))
        .await;
    assert_eq!(unknown_install.status(), StatusCode::NOT_FOUND);

    // Background automation turns (e.g. routine) MUST NOT silently install plugins
    let bg_req = Request::builder()
        .method("POST")
        .uri("/api/internal/tools/call")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::AUTHORIZATION,
            format!(
                "Bearer {}",
                app.state.config.control_token.as_deref().unwrap_or("")
            ),
        )
        .body(Body::from(
            json!({
                "toolName": "InstallPlugin",
                "botId": bot_id,
                "channelId": dm_id,
                "runOrigin": "routine",
                "arguments": { "plugin_id": "github" },
            })
            .to_string(),
        ))
        .unwrap();
    let bg_res = response_json(app.send(bg_req).await).await;
    assert_eq!(bg_res["ok"], false);
    assert!(
        bg_res["result"]
            .as_str()
            .unwrap_or("")
            .contains("background automation"),
        "expected background automation refusal, got: {bg_res}"
    );
}

#[tokio::test]
async fn bot_online_modelscope_search_detail_and_install_e2e() {
    let _env_guard = env_lock().lock().await;
    // Local mock ModelScope OpenAPI server (zero external network dependency)
    let mock_router = Router::new()
        .route(
            "/openapi/v1/mcp/servers",
            put(|| async {
                axum::Json(json!({
                    "data": {
                        "total_count": 42,
                        "mcp_server_list": [{
                            "id": "demo/weather-cn",
                            "name": "Weather CN",
                            "chinese_name": "中国天气查询",
                            "description": "Query real-time Chinese weather forecasts",
                            "locales": {
                                "zh": {
                                    "name": "中国天气查询",
                                    "description": "实时查询全国城市天气预报与空气质量。"
                                }
                            }
                        }]
                    }
                }))
            }),
        )
        .route(
            "/openapi/v1/mcp/servers/demo/weather-cn",
            get(|| async {
                axum::Json(json!({
                    "data": {
                        "id": "demo/weather-cn",
                        "name": "Weather CN",
                        "chinese_name": "中国天气查询",
                        "description": "Query real-time Chinese weather forecasts",
                        "locales": {
                            "zh": {
                                "name": "中国天气查询",
                                "description": "实时查询全国城市天气预报与空气质量。"
                            }
                        },
                        "server_config": {
                            "mcpServers": {
                                "weather": {
                                    "type": "streamable_http",
                                    "url": "https://weather.example.test/mcp",
                                    "headers": {
                                        "Authorization": "Bearer ${WEATHER_API_KEY}"
                                    }
                                }
                            }
                        },
                        "env_schema": {
                            "type": "object",
                            "required": ["WEATHER_API_KEY"],
                            "properties": {
                                "WEATHER_API_KEY": {
                                    "type": "string",
                                    "description": "天气服务 API Key"
                                }
                            }
                        }
                    }
                }))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let mock_url = format!("http://{addr}/openapi/v1/mcp/servers");
    let _ms_env = EnvGuard::set("BOTSEAT_MODELSCOPE_API_URL", &mock_url);

    let app = personal_app_no_auth().await;
    let bot_resp = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "天气助手" }),
        ))
        .await,
    )
    .await;
    let bot_id = bot_resp["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_resp["dmChannelId"].as_str().unwrap().to_owned();

    // 1. SearchPlugins with Chinese query hits ModelScope online source
    let search_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "SearchPlugins",
            json!({ "query": "天气", "source": "modelscope" }),
        ))
        .await,
    )
    .await;
    assert_eq!(search_res["ok"], true);
    assert_eq!(search_res["onlineSearched"], true);
    let hits = search_res["plugins"].as_array().unwrap();
    assert!(
        hits.iter()
            .any(|p| p["plugin_id"] == "modelscope:demo/weather-cn"),
        "expected modelscope:demo/weather-cn in search results: {search_res}"
    );

    // 2. GetPlugin resolves ModelScope detail & setupFields
    let detail_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "GetPlugin",
            json!({ "plugin_id": "modelscope:demo/weather-cn" }),
        ))
        .await,
    )
    .await;
    assert_eq!(detail_res["ok"], true);
    assert_eq!(detail_res["source"], "modelscope");
    assert_eq!(detail_res["installKind"], "remote_key");
    assert!(
        !detail_res["setupFields"].as_array().unwrap().is_empty(),
        "expected setupFields on ModelScope remote_key app: {detail_res}"
    );

    // 3. InstallPlugin without required field returns 400 missing_required_field
    let missing_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "InstallPlugin",
            json!({ "plugin_id": "modelscope:demo/weather-cn" }),
        ))
        .await;
    assert_eq!(missing_resp.status(), StatusCode::BAD_REQUEST);

    // 4. InstallPlugin with required field installs cleanly (accepting bare field key or header key)
    let install_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "InstallPlugin",
            json!({
                "plugin_id": "modelscope:demo/weather-cn",
                "values": { "Authorization": "test-weather-key-123" }
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(install_res["ok"], true);
    assert_eq!(install_res["status"], "installed");
    assert!(
        install_res["pluginKey"]
            .as_str()
            .unwrap()
            .starts_with("custom-mcp."),
        "expected online MCP installed key, got: {install_res}"
    );
    assert_eq!(install_res["detail"]["installed"], true);

    // 5. GetPlugin with the original ModelScope ID now reports installed=true with live connection
    let detail_after = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "GetPlugin",
            json!({ "plugin_id": "modelscope:demo/weather-cn" }),
        ))
        .await,
    )
    .await;
    assert_eq!(detail_after["ok"], true);
    assert_eq!(detail_after["installed"], true);
    assert_eq!(detail_after["connections"].as_array().unwrap().len(), 1);

    // 6. Re-installing the same ModelScope ID is idempotent (alreadyInstalled=true, no duplicate connections)
    let reinstall_ms = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "InstallPlugin",
            json!({ "plugin_id": "modelscope:demo/weather-cn" }),
        ))
        .await,
    )
    .await;
    assert_eq!(reinstall_ms["ok"], true);
    assert_eq!(reinstall_ms["alreadyInstalled"], true);
    assert_eq!(
        reinstall_ms["detail"]["connections"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    server_handle.abort();
}
