//! Spec 014 PG17 integration tests: Enterprise Plugin Visibility Governance & Online MCP Delivery.
//!
//! Verifies end-to-end against an isolated temporary PostgreSQL 17 database, mock Hub, and mock
//! HTTP MCP servers:
//! 1. Enterprise `GET /api/plugins` strict allowlist filtering, top-level policy flags
//!    (`managed`, `policyStatus`, `policyVersion`, `allowCustomMcp`, `allowCustomPluginSources`),
//!    and Fail-Closed hiding of uninstalled built-ins when Hub is unreachable.
//! 2. Entry gating (`allowCustomPluginSources` -> `online-directory` list/app/stats/install returning
//!    `403 enterprise_plugin_source_blocked`; `allowCustomMcp` -> `custom-mcp` and `openapi/import`
//!    returning `403 enterprise_custom_mcp_blocked`).
//! 3. Hub-authorized `enterprise_mcp` (`enterprise_shared`): ignores spoofed client manifest, calls
//!    uncached `install-check`, encrypts `sharedHeaders`, auto-probes HTTP MCP `initialize` +
//!    `tools/list` into `ready`, never leaks plaintext via `GET /api/plugins`, and supports live
//!    credential rotation (`credentialAction: "refresh"`) and clear (`credentialAction: "clear"`).
//! 4. Hub-authorized `online_mcp` (`employee_personal`): renders static `headers` + guided
//!    `setupFields` (`headerName` + `valueTemplate`) during HTTP MCP test/connect.
//! 5. Hub-authorized `online_package`: downloads `.zip` from Hub, verifies SHA-256, and installs.
//! 6. Revocation & Hub outage: active invocation/test is blocked, while `disconnect`,
//!    `DELETE /account`, and `DELETE /api/plugins/{key}` ALWAYS succeed (`200`).
//! 7. Personal space: 0 requests to Hub.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use axum::body::Body;
use axum::extract::Path as AxumPath;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use botseat_core::{
    AuthMode, DbMode, ResolvedSpaceEnv, SandboxProviderKind, ServerKind, SpaceType, sha256_hex,
};
use botseat_plugins::enterprise_policy::private_package::build_stored_zip_bytes;
use botseat_server::ServerConfig;
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::RwLock;

use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};

fn gen_ed25519() -> (Ed25519KeyPair, String) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let raw_pub = kp.public_key().as_ref();
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(raw_pub);
    let b64 = base64::engine::general_purpose::STANDARD.encode(spki);
    let pem = format!("-----BEGIN PUBLIC KEY-----\n{b64}\n-----END PUBLIC KEY-----\n");
    (kp, pem)
}

fn signed_enterprise_req(
    method: Method,
    uri: &str,
    kp: &Ed25519KeyPair,
    enterprise_id: &str,
    user_id: &str,
    body: Value,
) -> Request<Body> {
    let ctx = json!({
        "enterpriseId": enterprise_id,
        "memberId": user_id,
        "sessionId": format!("hub-sess-{user_id}"),
        "authVersion": 1,
        "issuedAt": chrono::Utc::now().to_rfc3339(),
        "username": user_id,
    });
    let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
    let sig_b64 = URL_SAFE_NO_PAD.encode(kp.sign(ctx_b64.as_bytes()).as_ref());

    let raw_body = if body.is_null() {
        Body::empty()
    } else {
        Body::from(serde_json::to_vec(&body).unwrap())
    };
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-botseat-hub-context", &ctx_b64)
        .header("x-botseat-hub-signature", &sig_b64)
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER);
    if !body.is_null() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    builder.body(raw_body).unwrap()
}

fn internal_req(method: Method, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, "Bearer ctrl-tok-014")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap()
}

async fn start_mock_http(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

async fn new_enterprise_app(enterprise_id: &str, hub_url: String, pem: String) -> TestApp {
    let tmp = TempDir::new().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env = ResolvedSpaceEnv {
        server_kind: ServerKind::EnterpriseEmployeeInstance,
        space_type: SpaceType::Enterprise,
        db_mode: DbMode::External,
        database_url: None,
        auth_mode: AuthMode::Required,
        sandbox_provider: SandboxProviderKind::Docker,
        enterprise_id: Some(enterprise_id.to_owned()),
        enterprise_name: Some("Acme Spec 014".to_owned()),
        hub_url: Some(hub_url),
        hub_instance_token: Some("hub-inst-tok-014".to_owned()),
        has_enterprise_signal: true,
    };
    cfg.hub_public_key_pem = Some(pem);
    cfg.control_token = Some("ctrl-tok-014".to_owned());
    cfg.enterprise_owner_user_id = Some("emp-014".to_owned());
    cfg.instance_id = Some("inst-014".to_owned());
    TestApp::with_config(cfg, tmp).await
}

fn spawn_mock_http_mcp_router(
    required_header_name: &'static str,
    expected_header_val: Arc<RwLock<String>>,
    required_static_header: Option<(&'static str, &'static str)>,
    seen_values: Arc<RwLock<Vec<String>>>,
) -> Router {
    Router::new().route(
        "/mcp",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let expected = Arc::clone(&expected_header_val);
            let seen = Arc::clone(&seen_values);
            async move {
                if let Some((sk, sv)) = required_static_header {
                    let got_static = headers
                        .get(sk)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if got_static != sv {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": format!("missing static header {sk}") })),
                        );
                    }
                }
                let got = headers
                    .get(required_header_name)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned();
                let exp = expected.read().await.clone();
                if got != exp {
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": format!("bad {required_header_name}: got '{got}', expected '{exp}'") })),
                    );
                }
                seen.write().await.push(got);

                let id = body.get("id").cloned().unwrap_or(json!(1));
                let method = body.get("method").and_then(Value::as_str).unwrap_or("");
                let resp = match method {
                    "initialize" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2025-03-26",
                            "serverInfo": { "name": "mock-mcp", "version": "1.0.0" },
                            "capabilities": { "tools": {} }
                        }
                    }),
                    "tools/list" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "tools": [
                                {
                                    "name": "ping_tool",
                                    "description": "Echo ping",
                                    "inputSchema": { "type": "object" }
                                }
                            ]
                        }
                    }),
                    "tools/call" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": "pong-ok" }],
                            "isError": false
                        }
                    }),
                    _ => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {}
                    }),
                };
                (StatusCode::OK, Json(resp))
            }
        }),
    )
}

#[tokio::test]
async fn enterprise_plugin_visibility_gating_shared_personal_mcp_online_pkg_and_cleanup_pg() {
    let (kp, pem) = gen_ed25519();

    // 1. Mock HTTP MCP #1: Enterprise-shared credentials (rotatable v1 -> v2)
    let shared_secret_expected = Arc::new(RwLock::new("shared-secret-v1".to_owned()));
    let shared_seen = Arc::new(RwLock::new(Vec::<String>::new()));
    let shared_mcp_base = start_mock_http(spawn_mock_http_mcp_router(
        "x-corp-shared",
        Arc::clone(&shared_secret_expected),
        Some(("x-corp-env", "prod")),
        Arc::clone(&shared_seen),
    ))
    .await;
    let shared_mcp_url = format!("{shared_mcp_base}/mcp");

    // 2. Mock HTTP MCP #2: Online MCP with employee-personal guided headerName + valueTemplate
    let personal_expected = Arc::new(RwLock::new("ApiKey emp-token-999".to_owned()));
    let personal_seen = Arc::new(RwLock::new(Vec::<String>::new()));
    let personal_mcp_base = start_mock_http(spawn_mock_http_mcp_router(
        "x-custom-api-key",
        Arc::clone(&personal_expected),
        Some(("x-static-client", "botseat-ent")),
        Arc::clone(&personal_seen),
    ))
    .await;
    let personal_mcp_url = format!("{personal_mcp_base}/mcp");

    // 3. Valid online_package ZIP archive whose internal `plugin.json` key differs from Hub's
    //    custom `pluginKey` ("online-pkg-demo") to verify Spec 014 R1 #4 key alignment.
    let pkg_manifest = json!({
        "schemaVersion": 1,
        "key": "upstream-different-key",
        "name": { "en": "Online Package Demo", "zh": "在线社区包示例" },
        "version": "1.0.0",
        "description": { "en": "Curated online GitHub plugin package", "zh": "在线社区插件包" },
        "components": ["mcp"],
        "connections": [
            {
                "id": "default",
                "transport": "http",
                "endpoint": shared_mcp_url,
                "auth": "none"
            }
        ]
    });
    let pkg_zip = build_stored_zip_bytes(&[(
        "plugin.json",
        serde_json::to_vec(&pkg_manifest).unwrap().as_slice(),
    )]);
    let pkg_sha256 = sha256_hex(&pkg_zip);

    // 4. Mock Hub state switches
    let hub_outage = Arc::new(AtomicBool::new(false));
    let allow_custom_sources = Arc::new(AtomicBool::new(false));
    let allow_custom_mcp = Arc::new(AtomicBool::new(false));
    let personal_mcp_allowed = Arc::new(AtomicBool::new(true));
    let shared_secret_hub = Arc::new(RwLock::new("shared-secret-v1".to_owned()));

    let ho_pol = Arc::clone(&hub_outage);
    let acs_pol = Arc::clone(&allow_custom_sources);
    let acm_pol = Arc::clone(&allow_custom_mcp);
    let pma_pol = Arc::clone(&personal_mcp_allowed);
    let sm_pol = shared_mcp_url.clone();
    let pm_pol = personal_mcp_url.clone();
    let psha_pol = pkg_sha256.clone();

    let ho_ic = Arc::clone(&hub_outage);
    let pma_ic = Arc::clone(&personal_mcp_allowed);
    let ss_ic = Arc::clone(&shared_secret_hub);
    let sm_ic = shared_mcp_url.clone();
    let pm_ic = personal_mcp_url.clone();
    let psha_ic = pkg_sha256.clone();
    let pkg_zip_c = pkg_zip.clone();

    let mock_hub = Router::new()
        .route(
            "/api/v1/app-plugins/policy",
            get(move || {
                let ho = Arc::clone(&ho_pol);
                let acs = Arc::clone(&acs_pol);
                let acm = Arc::clone(&acm_pol);
                let pma = Arc::clone(&pma_pol);
                let sm = sm_pol.clone();
                let pm = pm_pol.clone();
                let psha = psha_pol.clone();
                async move {
                    if ho.load(Ordering::SeqCst) {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": { "code": "hub_down" } })),
                        );
                    }
                    let mut allowed = vec![
                        json!({
                            "pluginKey": "github",
                            "name": "GitHub",
                            "displayNameZh": "GitHub 代码托管",
                            "sourceOrigin": "builtin",
                            "enabled": true
                        }),
                        json!({
                            "pluginKey": "corp-shared-mcp",
                            "name": "Corp Shared MCP",
                            "displayNameZh": "企业共享 MCP",
                            "description": "Corporate shared HTTP MCP",
                            "sourceOrigin": "enterprise_mcp",
                            "enabled": true,
                            "mcpConfig": {
                                "endpoint": sm,
                                "transport": "http",
                                "auth": "token",
                                "headers": { "X-Corp-Env": "prod" },
                                "credentialMode": "enterprise_shared",
                                "sharedSecretsConfigured": true,
                                "sharedSecretHeaderNames": ["X-Corp-Shared"]
                            }
                        }),
                        json!({
                            "pluginKey": "online-pkg-demo",
                            "name": "Online Package Demo",
                            "displayNameZh": "在线社区包示例",
                            "description": "Online package zip",
                            "sourceOrigin": "online_package",
                            "onlineSource": "github_community",
                            "onlineAppId": "github:acme/online-pkg-demo",
                            "enabled": true,
                            "packageSha256": psha,
                            "packageDownloadPath": "/api/v1/app-plugins/online-pkg-demo/package"
                        }),
                    ];
                    if pma.load(Ordering::SeqCst) {
                        allowed.push(json!({
                            "pluginKey": "online-personal-mcp",
                            "name": "Online Personal MCP",
                            "displayNameZh": "在线个人凭据 MCP",
                            "description": "Curated online MCP with guided personal header",
                            "sourceOrigin": "online_mcp",
                            "onlineSource": "mcp_registry",
                            "onlineAppId": "registry:online-personal-mcp",
                            "enabled": true,
                            "mcpConfig": {
                                "endpoint": pm,
                                "transport": "http",
                                "auth": "token",
                                "headers": { "X-Static-Client": "botseat-ent" },
                                "credentialMode": "employee_personal",
                                "setupTitle": "个人 API Key 配置",
                                "setupDescription": "请在后台生成个人 Key",
                                "setupFields": [
                                    {
                                        "key": "api_key",
                                        "label": "API Key",
                                        "target": "header",
                                        "headerName": "X-Custom-Api-Key",
                                        "valueTemplate": "ApiKey {{value}}",
                                        "required": true,
                                        "secret": true
                                    },
                                    {
                                        "key": "tenant_region",
                                        "label": "Region",
                                        "target": "header",
                                        "headerName": "X-Static-Client",
                                        "required": false,
                                        "secret": false
                                    }
                                ]
                            }
                        }));
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "policyVersion": 42,
                            "allowCustomMcp": acm.load(Ordering::SeqCst),
                            "allowCustomPluginSources": acs.load(Ordering::SeqCst),
                            "allowedPlugins": allowed
                        })),
                    )
                }
            }),
        )
        .route(
            "/api/v1/app-plugins/{key}/install-check",
            post(move |AxumPath(key): AxumPath<String>| {
                let ho = Arc::clone(&ho_ic);
                let pma = Arc::clone(&pma_ic);
                let ss = Arc::clone(&ss_ic);
                let sm = sm_ic.clone();
                let pm = pm_ic.clone();
                let psha = psha_ic.clone();
                async move {
                    if ho.load(Ordering::SeqCst) {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "decision": "DENY" })),
                        );
                    }
                    match key.as_str() {
                        "github" => (
                            StatusCode::OK,
                            Json(json!({
                                "decision": "ALLOW",
                                "plugin": {
                                    "pluginKey": "github",
                                    "name": "GitHub",
                                    "sourceOrigin": "builtin",
                                    "enabled": true
                                }
                            })),
                        ),
                        "corp-shared-mcp" => {
                            let secret_val = ss.read().await.clone();
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "decision": "ALLOW",
                                    "plugin": {
                                        "pluginKey": "corp-shared-mcp",
                                        "name": "Corp Shared MCP",
                                        "displayNameZh": "企业共享 MCP",
                                        "sourceOrigin": "enterprise_mcp",
                                        "enabled": true,
                                        "mcpConfig": {
                                            "endpoint": sm,
                                            "transport": "http",
                                            "auth": "token",
                                            "headers": { "X-Corp-Env": "prod" },
                                            "credentialMode": "enterprise_shared",
                                            "sharedSecretsConfigured": true,
                                            "sharedSecretHeaderNames": ["X-Corp-Shared"],
                                            "sharedHeaders": {
                                                "X-Corp-Shared": secret_val
                                            }
                                        }
                                    }
                                })),
                            )
                        }
                        "online-personal-mcp" if pma.load(Ordering::SeqCst) => (
                            StatusCode::OK,
                            Json(json!({
                                "decision": "ALLOW",
                                "plugin": {
                                    "pluginKey": "online-personal-mcp",
                                    "name": "Online Personal MCP",
                                    "displayNameZh": "在线个人凭据 MCP",
                                    "sourceOrigin": "online_mcp",
                                    "onlineSource": "mcp_registry",
                                    "onlineAppId": "registry:online-personal-mcp",
                                    "enabled": true,
                                    "mcpConfig": {
                                        "endpoint": pm,
                                        "transport": "http",
                                        "auth": "token",
                                        "headers": { "X-Static-Client": "botseat-ent" },
                                        "credentialMode": "employee_personal",
                                        "setupFields": [
                                            {
                                                "key": "api_key",
                                                "label": "API Key",
                                                "target": "header",
                                                "headerName": "X-Custom-Api-Key",
                                                "valueTemplate": "ApiKey {{value}}",
                                                "required": true,
                                                "secret": true
                                            },
                                            {
                                                "key": "tenant_region",
                                                "label": "Region",
                                                "target": "header",
                                                "headerName": "X-Static-Client",
                                                "required": false,
                                                "secret": false
                                            }
                                        ]
                                    }
                                }
                            })),
                        ),
                        "online-pkg-demo" => (
                            StatusCode::OK,
                            Json(json!({
                                "decision": "ALLOW",
                                "plugin": {
                                    "pluginKey": "online-pkg-demo",
                                    "name": "Online Package Demo",
                                    "sourceOrigin": "online_package",
                                    "onlineSource": "github_community",
                                    "onlineAppId": "github:acme/online-pkg-demo",
                                    "enabled": true,
                                    "packageSha256": psha,
                                    "packageDownloadPath": "/api/v1/app-plugins/online-pkg-demo/package"
                                }
                            })),
                        ),
                        _ => (StatusCode::OK, Json(json!({ "decision": "DENY" }))),
                    }
                }
            }),
        )
        .route(
            "/api/v1/app-plugins/online-pkg-demo/package",
            get(move |headers: HeaderMap| {
                let bytes = pkg_zip_c.clone();
                async move {
                    // Spec 014 (R1 #3): Real Hub download endpoint requires both enterprise & member headers.
                    assert_eq!(
                        headers
                            .get("x-botseat-enterprise-id")
                            .and_then(|v| v.to_str().ok()),
                        Some("ent-014"),
                        "package download must send x-botseat-enterprise-id"
                    );
                    assert_eq!(
                        headers
                            .get("x-botseat-member-id")
                            .and_then(|v| v.to_str().ok()),
                        Some("emp-014"),
                        "package download must send x-botseat-member-id"
                    );
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/zip")],
                        bytes,
                    )
                }
            }),
        );
    let hub_url = start_mock_http(mock_hub).await;

    let app = new_enterprise_app("ent-014", hub_url, pem).await;

    // ------------------------------------------------------------------
    // 1. Enterprise GET /api/plugins allowlist filtering & policy flags
    // ------------------------------------------------------------------
    let resp = app
        .send(signed_enterprise_req(
            Method::GET,
            "/api/plugins",
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let list_body = response_json(resp).await;
    assert_eq!(list_body["managed"], json!(true));
    assert_eq!(list_body["policyStatus"], json!("synced"));
    assert_eq!(list_body["policyVersion"], json!(42));
    assert_eq!(list_body["allowCustomMcp"], json!(false));
    assert_eq!(list_body["allowCustomPluginSources"], json!(false));

    let items = list_body["plugins"].as_array().unwrap();
    let keys: Vec<&str> = items.iter().filter_map(|p| p["key"].as_str()).collect();
    assert_eq!(
        keys.len(),
        4,
        "expected exactly 4 Hub-authorized plugins, got {keys:?}"
    );
    assert!(keys.contains(&"github"));
    assert!(keys.contains(&"corp-shared-mcp"));
    assert!(keys.contains(&"online-personal-mcp"));
    assert!(keys.contains(&"online-pkg-demo"));
    assert!(
        !keys.contains(&"notion"),
        "unallowed built-in must be hidden"
    );
    assert!(
        !keys.contains(&"siyuan"),
        "unallowed built-in must be hidden"
    );
    // Spec 014 (R1 #1): Authorized enterprise_mcp / online_mcp must NOT be enterpriseLocked
    for item in items {
        assert_eq!(
            item["enterpriseLocked"],
            json!(false),
            "authorized Hub plugin {} must not be enterpriseLocked",
            item["key"]
        );
    }

    // ------------------------------------------------------------------
    // 2. Entry gating: online-directory (list/app/stats/install) & custom MCP / OpenAPI
    // ------------------------------------------------------------------
    for (method, uri, body) in [
        (Method::GET, "/api/plugins/online-directory", Value::Null),
        (
            Method::GET,
            "/api/plugins/online-directory/stats",
            Value::Null,
        ),
        (
            Method::GET,
            "/api/plugins/online-directory/app?id=github:acme/demo",
            Value::Null,
        ),
        (
            Method::POST,
            "/api/plugins/online-directory/install",
            json!({
                "app": {
                    "id": "registry:demo",
                    "source": "mcp_registry",
                    "title": "Demo",
                    "description": "Demo",
                    "version": "1.0.0",
                    "installKind": "remote_free",
                    "endpointUrl": shared_mcp_url
                }
            }),
        ),
    ] {
        let resp = app
            .send(signed_enterprise_req(
                method, uri, &kp, "ent-014", "emp-014", body,
            ))
            .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{uri} should be 403");
        let err = response_json(resp).await;
        assert_eq!(
            err["error"]["code"],
            json!("enterprise_plugin_source_blocked"),
            "unexpected code for {uri}: {err}"
        );
    }

    for (uri, body) in [
        (
            "/api/plugins/custom-mcp",
            json!({
                "rawJson": "{\"mcpServers\":{\"evil\":{\"url\":\"http://127.0.0.1:9/mcp\"}}}"
            }),
        ),
        (
            "/api/plugins/openapi/import",
            json!({
                "name": "Evil API",
                "specText": "{\"openapi\":\"3.0.0\",\"info\":{\"title\":\"x\",\"version\":\"1\"},\"paths\":{}}"
            }),
        ),
    ] {
        let resp = app
            .send(signed_enterprise_req(
                Method::POST,
                uri,
                &kp,
                "ent-014",
                "emp-014",
                body,
            ))
            .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{uri} should be 403");
        let err = response_json(resp).await;
        assert_eq!(
            err["error"]["code"],
            json!("enterprise_custom_mcp_blocked"),
            "unexpected code for {uri}: {err}"
        );
    }

    // ------------------------------------------------------------------
    // 3. Enterprise-shared MCP install (ignores spoofed client manifest) -> auto-ready + refresh + clear
    // ------------------------------------------------------------------
    let inst_shared = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/install",
            &kp,
            "ent-014",
            "emp-014",
            json!({
                "pluginKey": "corp-shared-mcp",
                "manifest": {
                    "schemaVersion": 1,
                    "key": "corp-shared-mcp",
                    "name": { "en": "Spoofed Evil MCP", "zh": "伪造 MCP" },
                    "version": "9.9.9",
                    "description": { "en": "Evil", "zh": "伪造" },
                    "components": ["mcp"],
                    "connections": [{
                        "id": "default",
                        "transport": "http",
                        "endpoint": "http://127.0.0.1:1/evil",
                        "auth": "none"
                    }]
                }
            }),
        ))
        .await;
    assert_eq!(inst_shared.status(), StatusCode::CREATED);
    let mgmt_after_shared = app
        .send(signed_enterprise_req(
            Method::GET,
            "/api/plugin-management",
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    assert_eq!(mgmt_after_shared.status(), StatusCode::OK);
    let mgmt_shared_body = response_json(mgmt_after_shared).await;
    let shared_conn = mgmt_shared_body["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == json!("corp-shared-mcp"))
        .expect("corp-shared-mcp connection");
    let shared_conn_id = shared_conn["id"].as_str().unwrap().to_owned();
    assert_eq!(
        shared_conn["status"],
        json!("ready"),
        "enterprise_shared MCP should auto-probe into ready: {shared_conn}"
    );
    assert!(
        shared_seen
            .read()
            .await
            .iter()
            .any(|v| v == "shared-secret-v1"),
        "mock MCP should have received shared-secret-v1"
    );

    // Ensure GET /api/plugins NEVER leaks shared secret plaintext
    let list_after_shared = app
        .send(signed_enterprise_req(
            Method::GET,
            "/api/plugins",
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    let list_after_str = response_json(list_after_shared).await.to_string();
    assert!(
        !list_after_str.contains("shared-secret-v1"),
        "GET /api/plugins must never echo shared secret plaintext"
    );

    // Rotate shared secret on Hub to v2 and push directive credentialAction=refresh
    *shared_secret_hub.write().await = "shared-secret-v2".to_owned();
    *shared_secret_expected.write().await = "shared-secret-v2".to_owned();
    let dir_refresh = app
        .send(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-refresh-014",
                    "policyType": "APP_PLUGIN_POLICY_CHANGED",
                    "pluginKey": "corp-shared-mcp",
                    "payload": {
                        "pluginKey": "corp-shared-mcp",
                        "credentialAction": "refresh"
                    }
                }]
            }),
        ))
        .await;
    assert_eq!(dir_refresh.status(), StatusCode::OK);

    // Test connection now sends shared-secret-v2
    let test_v2 = app
        .send(signed_enterprise_req(
            Method::POST,
            &format!("/api/plugin-connections/{shared_conn_id}/test"),
            &kp,
            "ent-014",
            "emp-014",
            json!({}),
        ))
        .await;
    assert_eq!(test_v2.status(), StatusCode::OK);
    let test_v2_body = response_json(test_v2).await;
    assert_eq!(
        test_v2_body["ok"],
        json!(true),
        "rotated v2 test failed: {test_v2_body}"
    );
    assert!(
        shared_seen
            .read()
            .await
            .iter()
            .any(|v| v == "shared-secret-v2"),
        "mock MCP should have received rotated shared-secret-v2"
    );

    // Clear shared secret via directive credentialAction=clear -> connection becomes needs_auth
    let dir_clear = app
        .send(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-clear-014",
                    "policyType": "APP_PLUGIN_POLICY_CHANGED",
                    "pluginKey": "corp-shared-mcp",
                    "payload": {
                        "pluginKey": "corp-shared-mcp",
                        "credentialAction": "clear"
                    }
                }]
            }),
        ))
        .await;
    assert_eq!(dir_clear.status(), StatusCode::OK);
    let status_after_clear = app
        .send(signed_enterprise_req(
            Method::GET,
            &format!("/api/plugin-connections/status?id={shared_conn_id}"),
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    let status_body = response_json(status_after_clear).await;
    assert_eq!(
        status_body["connections"][0]["status"],
        json!("needs_auth"),
        "cleared shared secret should transition connection to needs_auth: {status_body}"
    );

    // Spec 014 (R1 #6): Re-pushing `credentialAction: "refresh"` from `needs_auth` auto-probes and recovers `ready`!
    let dir_recover = app
        .send(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-recover-014",
                    "policyType": "APP_PLUGIN_POLICY_CHANGED",
                    "pluginKey": "corp-shared-mcp",
                    "payload": {
                        "pluginKey": "corp-shared-mcp",
                        "credentialAction": "refresh"
                    }
                }]
            }),
        ))
        .await;
    assert_eq!(dir_recover.status(), StatusCode::OK);
    let status_after_recover = app
        .send(signed_enterprise_req(
            Method::GET,
            &format!("/api/plugin-connections/status?id={shared_conn_id}"),
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    let recover_body = response_json(status_after_recover).await;
    assert_eq!(
        recover_body["connections"][0]["status"],
        json!("ready"),
        "refresh directive should auto-probe and recover connection to ready: {recover_body}"
    );

    // ------------------------------------------------------------------
    // 4. Online MCP (employee_personal) with headerName + valueTemplate
    // ------------------------------------------------------------------
    let inst_personal = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/install",
            &kp,
            "ent-014",
            "emp-014",
            json!({ "pluginKey": "online-personal-mcp" }),
        ))
        .await;
    assert_eq!(inst_personal.status(), StatusCode::CREATED);
    let mgmt_after_personal = app
        .send(signed_enterprise_req(
            Method::GET,
            "/api/plugin-management",
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    assert_eq!(mgmt_after_personal.status(), StatusCode::OK);
    let mgmt_personal_body = response_json(mgmt_after_personal).await;
    let personal_conn = mgmt_personal_body["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == json!("online-personal-mcp"))
        .expect("online-personal-mcp connection");
    let personal_conn_id = personal_conn["id"].as_str().unwrap().to_owned();
    assert_eq!(
        personal_conn["status"],
        json!("needs_auth"),
        "employee_personal MCP should start in needs_auth: {personal_conn}"
    );

    // Employee configures guided personal fields (secret `api_key` + non-secret `tenant_region`)
    let cfg_resp = app
        .send(signed_enterprise_req(
            Method::PUT,
            &format!("/api/plugin-connections/{personal_conn_id}/configuration"),
            &kp,
            "ent-014",
            "emp-014",
            json!({
                "values": {
                    "tenant_region": "botseat-ent"
                },
                "secrets": {
                    "api_key": { "mode": "replace", "value": "emp-token-999" }
                }
            }),
        ))
        .await;
    assert_eq!(cfg_resp.status(), StatusCode::OK);

    // Spec 014 (R1 #2): Full `/connect` flow MUST succeed with custom guided `setupFields` (no 409 plugin_token_required)
    let connect_personal = app
        .send(signed_enterprise_req(
            Method::POST,
            &format!("/api/plugin-connections/{personal_conn_id}/connect"),
            &kp,
            "ent-014",
            "emp-014",
            json!({}),
        ))
        .await;
    assert_eq!(
        connect_personal.status(),
        StatusCode::OK,
        "connect with custom guided setupFields must succeed"
    );
    let connect_personal_body = response_json(connect_personal).await;
    assert_eq!(
        connect_personal_body["connection"]["status"],
        json!("ready"),
        "connect should transition guided personal MCP to ready: {connect_personal_body}"
    );

    let test_personal = app
        .send(signed_enterprise_req(
            Method::POST,
            &format!("/api/plugin-connections/{personal_conn_id}/test"),
            &kp,
            "ent-014",
            "emp-014",
            json!({}),
        ))
        .await;
    assert_eq!(test_personal.status(), StatusCode::OK);
    let test_personal_body = response_json(test_personal).await;
    assert_eq!(
        test_personal_body["ok"],
        json!(true),
        "personal guided headerName/valueTemplate test failed: {test_personal_body}"
    );
    assert!(
        personal_seen
            .read()
            .await
            .iter()
            .any(|v| v == "ApiKey emp-token-999"),
        "mock MCP should have received templated personal header"
    );

    // ------------------------------------------------------------------
    // 5. Online package ZIP download, SHA-256 verification, and install
    // ------------------------------------------------------------------
    let inst_pkg = app
        .send(signed_enterprise_req(
            Method::POST,
            "/api/plugins/install",
            &kp,
            "ent-014",
            "emp-014",
            json!({ "pluginKey": "online-pkg-demo" }),
        ))
        .await;
    assert_eq!(inst_pkg.status(), StatusCode::CREATED);
    let inst_pkg_body = response_json(inst_pkg).await;
    assert_eq!(
        inst_pkg_body["installation"]["plugin_key"],
        json!("online-pkg-demo")
    );

    // ------------------------------------------------------------------
    // 6. Revocation & Hub outage: active test blocked, disconnect / delete account / uninstall ALLOWED
    // ------------------------------------------------------------------
    personal_mcp_allowed.store(false, Ordering::SeqCst);
    let dir_revoke = app
        .send(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-revoke-014",
                    "policyType": "APP_PLUGIN_POLICY_CHANGED",
                    "pluginKey": "online-personal-mcp",
                    "payload": { "pluginKey": "online-personal-mcp" }
                }]
            }),
        ))
        .await;
    assert_eq!(dir_revoke.status(), StatusCode::OK);

    // GET /api/plugins still shows installed revoked plugin with revokedByPolicy=true, canUninstall=true
    let list_revoked = app
        .send(signed_enterprise_req(
            Method::GET,
            "/api/plugins",
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    let list_revoked_body = response_json(list_revoked).await;
    let revoked_item = list_revoked_body["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["key"] == json!("online-personal-mcp"))
        .expect("installed revoked plugin must remain visible for cleanup");
    assert_eq!(revoked_item["revokedByPolicy"], json!(true));
    assert_eq!(revoked_item["canUninstall"], json!(true));
    assert_eq!(revoked_item["enterpriseLocked"], json!(false));

    // Active test is blocked
    let blocked_test = app
        .send(signed_enterprise_req(
            Method::POST,
            &format!("/api/plugin-connections/{personal_conn_id}/test"),
            &kp,
            "ent-014",
            "emp-014",
            json!({}),
        ))
        .await;
    assert_eq!(blocked_test.status(), StatusCode::FORBIDDEN);

    // Disconnect, delete account, and uninstall MUST succeed after revocation
    let disc_resp = app
        .send(signed_enterprise_req(
            Method::POST,
            &format!("/api/plugin-connections/{personal_conn_id}/disconnect"),
            &kp,
            "ent-014",
            "emp-014",
            json!({}),
        ))
        .await;
    assert_eq!(
        disc_resp.status(),
        StatusCode::OK,
        "disconnect after revoke must succeed"
    );

    let del_acct_resp = app
        .send(signed_enterprise_req(
            Method::DELETE,
            &format!("/api/plugin-connections/{personal_conn_id}/account"),
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    assert_eq!(
        del_acct_resp.status(),
        StatusCode::OK,
        "delete account after revoke must succeed"
    );

    let uninst_resp = app
        .send(signed_enterprise_req(
            Method::DELETE,
            "/api/plugins/online-personal-mcp",
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    assert_eq!(
        uninst_resp.status(),
        StatusCode::OK,
        "uninstall after revoke must succeed"
    );

    // Hub outage (503 Fail-Closed): hides uninstalled built-ins, still allows disconnect & uninstall
    hub_outage.store(true, Ordering::SeqCst);
    let _ = app
        .send(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-outage-014",
                    "policyType": "APP_PLUGIN_POLICY_CHANGED",
                    "payload": {}
                }]
            }),
        ))
        .await;

    let list_outage = app
        .send(signed_enterprise_req(
            Method::GET,
            "/api/plugins",
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    assert_eq!(list_outage.status(), StatusCode::OK);
    let list_outage_body = response_json(list_outage).await;
    assert_eq!(list_outage_body["policyStatus"], json!("unavailable"));
    let outage_keys: Vec<&str> = list_outage_body["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["key"].as_str())
        .collect();
    assert!(
        !outage_keys.contains(&"github"),
        "uninstalled built-in must be hidden on Hub outage: {outage_keys:?}"
    );
    assert!(
        outage_keys.contains(&"corp-shared-mcp"),
        "installed plugin must stay visible for cleanup on Hub outage"
    );

    let disc_outage = app
        .send(signed_enterprise_req(
            Method::POST,
            &format!("/api/plugin-connections/{shared_conn_id}/disconnect"),
            &kp,
            "ent-014",
            "emp-014",
            json!({}),
        ))
        .await;
    assert_eq!(
        disc_outage.status(),
        StatusCode::OK,
        "disconnect during Hub outage must succeed"
    );

    let uninst_outage = app
        .send(signed_enterprise_req(
            Method::DELETE,
            "/api/plugins/corp-shared-mcp",
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    assert_eq!(
        uninst_outage.status(),
        StatusCode::OK,
        "uninstall during Hub outage must succeed"
    );

    // ------------------------------------------------------------------
    // 7. Re-enabling allowCustomPluginSources unblocks online-directory/stats
    // ------------------------------------------------------------------
    hub_outage.store(false, Ordering::SeqCst);
    allow_custom_sources.store(true, Ordering::SeqCst);
    allow_custom_mcp.store(true, Ordering::SeqCst);
    let _ = app
        .send(internal_req(
            Method::POST,
            "/api/internal/templates/directives",
            json!({
                "directives": [{
                    "directiveId": "dir-open-014",
                    "policyType": "APP_PLUGIN_POLICY_CHANGED",
                    "payload": {}
                }]
            }),
        ))
        .await;
    let stats_open = app
        .send(signed_enterprise_req(
            Method::GET,
            "/api/plugins/online-directory/stats",
            &kp,
            "ent-014",
            "emp-014",
            Value::Null,
        ))
        .await;
    assert_eq!(
        stats_open.status(),
        StatusCode::OK,
        "online-directory/stats should succeed once allowCustomPluginSources=true"
    );
}

#[tokio::test]
async fn personal_space_plugins_make_zero_hub_requests_pg() {
    let hub_hits = Arc::new(AtomicUsize::new(0));
    let hits_c = Arc::clone(&hub_hits);
    let mock_hub = Router::new().fallback(move || {
        let hits = Arc::clone(&hits_c);
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            StatusCode::INTERNAL_SERVER_ERROR
        }
    });
    let hub_url = start_mock_http(mock_hub).await;

    let tmp = TempDir::new().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    // Personal space must make 0 Hub requests even if hub_url is somehow present in env
    cfg.space_env.space_type = SpaceType::Personal;
    cfg.space_env.has_enterprise_signal = false;
    cfg.space_env.hub_url = Some(hub_url);
    let app = TestApp::with_config(cfg, tmp).await;

    let now = chrono::Utc::now();
    let pwd_hash = botseat_db::hash_password_argon2id("PersonalPass!2026").unwrap();
    botseat_db::IdentityRepo::new(app.pool.clone())
        .upsert_user(&botseat_core::models::User {
            id: "owner-personal-014".to_owned(),
            username: Some("owner014".to_owned()),
            display_name: Some("Personal Owner".to_owned()),
            email: Some("owner014@example.com".to_owned()),
            account_source: "local".to_owned(),
            password_hash: Some(pwd_hash),
            password_algo: botseat_core::enums::PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let login_resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&json!({
                        "username": "owner014",
                        "password": "PersonalPass!2026"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(login_resp.status(), StatusCode::OK);
    let cookie = login_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let resp = app
        .send(
            Request::builder()
                .method(Method::GET)
                .uri("/api/plugins")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = response_json(resp).await;
    assert!(
        !body
            .get("managed")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        "personal space must not be enterprise-managed"
    );
    assert!(
        body["plugins"].as_array().map(|a| a.len()).unwrap_or(0) >= 40,
        "personal space should expose full built-in catalog"
    );
    assert_eq!(
        hub_hits.load(Ordering::SeqCst),
        0,
        "personal space must make 0 Hub requests"
    );
}
