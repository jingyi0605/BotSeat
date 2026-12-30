//! Spec 012 Task 5.3 Condition C3: Server-side `oauthCallbackMode = desktop` PG17 E2E tests.
//!
//! Spins up a real local mock OAuth 2.1 provider enforcing PKCE (`S256`) and verifies:
//! 1. Persisting and reading `oauthCallbackMode = "desktop"` and `oauthLoopbackPort` via
//!    `PUT/GET /api/v0/plugin-connections/:id/configuration`.
//! 2. Rejecting desktop-mode start without `redirectUri` (`409 plugin_oauth_desktop_required`)
//!    and rejecting non-desktop redirect URIs (`400 plugin_oauth_redirect_invalid`).
//! 3. Full desktop loopback callback flow (`http://127.0.0.1:<port>/callback`) -> mock provider
//!    authorize -> 302 redirect -> `POST .../authenticate/callback` -> PKCE token exchange ->
//!    connection transitions to `ready` with encrypted secrets persisted.
//! 4. Full desktop deep-link callback flow (`botseat://app/v1/oauth/callback`) -> mock provider
//!    authorize -> 302 redirect -> `POST .../authenticate/callback` -> PKCE token exchange ->
//!    connection transitions to `ready`.
//! 5. Security/lifecycle checks: single-use state replay rejection, mismatched `redirectUri` /
//!    `oauthCallbackMode` rejection, provider `error = access_denied` clean cancellation, and
//!    `POST .../authenticate/cancel` with `{ state, redirectUri }`.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::{Form, Query, State as AxumState};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Redirect};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use botseat_core::enums::PasswordAlgo;
use botseat_core::models::User;
use botseat_db::IdentityRepo;
use botseat_server::config::ServerConfig;
use chrono::Utc;
use common::{TestApp, response_json};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
struct IssuedAuthCode {
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
}

#[derive(Default)]
struct MockOAuthProviderState {
    codes: Mutex<HashMap<String, IssuedAuthCode>>,
    token_requests: Mutex<Vec<HashMap<String, String>>>,
}

async fn mock_authorize(
    AxumState(state): AxumState<Arc<MockOAuthProviderState>>,
    Query(params): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let client_id = params.get("client_id").cloned().unwrap_or_default();
    let redirect_uri = params.get("redirect_uri").cloned().unwrap_or_default();
    let oauth_state = params.get("state").cloned().unwrap_or_default();
    let code_challenge = params.get("code_challenge").cloned().unwrap_or_default();
    let challenge_method = params
        .get("code_challenge_method")
        .cloned()
        .unwrap_or_default();
    assert_eq!(challenge_method, "S256", "mock provider requires PKCE S256");

    let code = format!("mock_code_{}", uuid::Uuid::new_v4().simple());
    state.codes.lock().unwrap().insert(
        code.clone(),
        IssuedAuthCode {
            client_id,
            redirect_uri: redirect_uri.clone(),
            code_challenge,
        },
    );

    let sep = if redirect_uri.contains('?') { '&' } else { '?' };
    let location = format!("{redirect_uri}{sep}code={code}&state={oauth_state}");
    Redirect::temporary(&location)
}

async fn mock_token(
    AxumState(state): AxumState<Arc<MockOAuthProviderState>>,
    Form(form): Form<HashMap<String, String>>,
) -> impl IntoResponse {
    state.token_requests.lock().unwrap().push(form.clone());
    let grant_type = form.get("grant_type").map(String::as_str).unwrap_or("");
    let code = form.get("code").map(String::as_str).unwrap_or("");
    let client_id = form.get("client_id").map(String::as_str).unwrap_or("");
    let redirect_uri = form.get("redirect_uri").map(String::as_str).unwrap_or("");
    let code_verifier = form.get("code_verifier").map(String::as_str).unwrap_or("");

    if grant_type != "authorization_code" {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "unsupported_grant_type" })),
        );
    }

    let Some(issued) = state.codes.lock().unwrap().remove(code) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_grant" })),
        );
    };

    let computed_challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(code_verifier.as_bytes()));
    if issued.client_id != client_id
        || issued.redirect_uri != redirect_uri
        || issued.code_challenge != computed_challenge
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "invalid_grant", "detail": "PKCE or redirect_uri mismatch" })),
        );
    }

    (
        StatusCode::OK,
        Json(json!({
            "access_token": format!("mock_access_{code}"),
            "refresh_token": format!("mock_refresh_{code}"),
            "token_type": "Bearer",
            "expires_in": 3600,
            "sub": "desktop-oauth-user@example.com"
        })),
    )
}

async fn spawn_mock_oauth_provider() -> (String, Arc<MockOAuthProviderState>) {
    let state = Arc::new(MockOAuthProviderState::default());
    let app = Router::new()
        .route("/oauth/authorize", get(mock_authorize))
        .route("/oauth/token", post(mock_token))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://127.0.0.1:{port}"), state)
}

async fn send_json(
    app: &TestApp,
    method: Method,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie);
    let payload = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let resp = app.send(builder.body(payload).unwrap()).await;
    let status = resp.status();
    let json = response_json(resp).await;
    (status, json)
}

async fn setup_owner_cookie(app: &TestApp) -> String {
    let now = Utc::now();
    IdentityRepo::new(app.pool.clone())
        .upsert_user(&User {
            id: "desktop-oauth-owner".to_owned(),
            username: Some("oauth_owner".to_owned()),
            display_name: Some("OAuth Owner".to_owned()),
            email: Some("oauth_owner@example.com".to_owned()),
            account_source: "local".to_owned(),
            password_hash: Some(botseat_db::hash_password_argon2id("StrongPassword123!").unwrap()),
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let login_res = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "username": "oauth_owner", "password": "StrongPassword123!" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(login_res.status(), StatusCode::OK);
    login_res
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn desktop_oauth_callback_mode_loopback_and_deep_link_pkce_e2e() {
    let tmp = TempDir::new().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.public_url = Some("http://127.0.0.1:8787".to_owned());
    let app = TestApp::with_config(cfg, tmp).await;
    let cookie = setup_owner_cookie(&app).await;
    let (provider_base, provider_state) = spawn_mock_oauth_provider().await;

    // 1. Install built-in OAuth plugin (notion) and locate its connection
    let (st_inst, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "notion" })),
    )
    .await;
    assert!(matches!(st_inst, StatusCode::OK | StatusCode::CREATED));

    let (st_mgmt, mgmt) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugin-management",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_mgmt, StatusCode::OK);
    let cid = mgmt["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == "notion")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2. Configure oauthCallbackMode = "desktop" and oauthLoopbackPort = 43210
    let (st_put, cfg_after) = send_json(
        &app,
        Method::PUT,
        &format!("/api/v0/plugin-connections/{cid}/configuration"),
        &cookie,
        Some(json!({
            "values": {},
            "secrets": {},
            "oauthCallbackMode": "desktop",
            "oauthLoopbackPort": 43210
        })),
    )
    .await;
    assert_eq!(st_put, StatusCode::OK);
    assert_eq!(cfg_after["oauthCallbackMode"], "desktop");
    assert_eq!(cfg_after["resolvedOAuthCallbackMode"], "desktop");
    assert_eq!(cfg_after["oauthLoopbackPort"], 43210);

    // 3. Desktop mode without redirectUri -> 409 plugin_oauth_desktop_required
    let (st_missing, err_missing) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate"),
        &cookie,
        Some(json!({
            "authorizationEndpoint": format!("{provider_base}/oauth/authorize"),
            "tokenEndpoint": format!("{provider_base}/oauth/token"),
            "clientId": "desktop-client-id"
        })),
    )
    .await;
    assert_eq!(st_missing, StatusCode::CONFLICT);
    assert_eq!(
        err_missing["error"]["code"],
        "plugin_oauth_desktop_required"
    );

    // 4. Desktop mode with non-desktop redirectUri -> 400 plugin_oauth_redirect_invalid
    let (st_bad_redir, err_bad_redir) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate"),
        &cookie,
        Some(json!({
            "authorizationEndpoint": format!("{provider_base}/oauth/authorize"),
            "tokenEndpoint": format!("{provider_base}/oauth/token"),
            "clientId": "desktop-client-id",
            "redirectUri": "https://evil.example/callback",
            "oauthCallbackMode": "desktop"
        })),
    )
    .await;
    assert_eq!(st_bad_redir, StatusCode::BAD_REQUEST);
    assert_eq!(
        err_bad_redir["error"]["code"],
        "plugin_oauth_redirect_invalid"
    );

    // 5. Full loopback desktop OAuth flow with PKCE verification
    let loopback_redirect = "http://127.0.0.1:43210/callback";
    let loopback_state = "desktop_loopback_state_0123456789";
    let (st_start, started) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate"),
        &cookie,
        Some(json!({
            "authorizationEndpoint": format!("{provider_base}/oauth/authorize"),
            "tokenEndpoint": format!("{provider_base}/oauth/token"),
            "clientId": "desktop-client-id",
            "redirectUri": loopback_redirect,
            "state": loopback_state,
            "oauthCallbackMode": "desktop",
            "scope": "read write",
            "force": true
        })),
    )
    .await;
    assert_eq!(st_start, StatusCode::OK);
    assert_eq!(started["oauthCallbackMode"], "desktop");
    assert_eq!(started["redirectUri"], loopback_redirect);
    assert_eq!(started["state"], loopback_state);
    assert_eq!(started["codeChallengeMethod"], "S256");

    // Simulate browser hitting mock OAuth provider authorize URL (no auto-redirect)
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let auth_resp = http
        .get(started["authorizationUrl"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(auth_resp.status(), StatusCode::TEMPORARY_REDIRECT);
    let location = auth_resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let parsed_cb = url::Url::parse(&location).unwrap();
    assert_eq!(
        parsed_cb.origin().ascii_serialization(),
        "http://127.0.0.1:43210"
    );
    assert_eq!(parsed_cb.path(), "/callback");
    let cb_params: HashMap<String, String> = parsed_cb.query_pairs().into_owned().collect();
    assert_eq!(
        cb_params.get("state").map(String::as_str),
        Some(loopback_state)
    );
    let auth_code = cb_params.get("code").unwrap().clone();

    // Mismatched redirectUri on callback must fail with 400 plugin_oauth_session_changed
    // without consuming the valid state
    let (st_mismatch, err_mismatch) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate/callback"),
        &cookie,
        Some(json!({
            "state": loopback_state,
            "code": auth_code,
            "redirectUri": "http://127.0.0.1:43211/callback",
            "oauthCallbackMode": "desktop"
        })),
    )
    .await;
    assert_eq!(st_mismatch, StatusCode::BAD_REQUEST);
    assert_eq!(
        err_mismatch["error"]["code"],
        "plugin_oauth_session_changed"
    );

    // Valid desktop callback posts code+state+redirectUri -> PKCE exchange -> ready
    let (st_ex, exchanged) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate/callback"),
        &cookie,
        Some(json!({
            "state": loopback_state,
            "code": auth_code,
            "redirectUri": loopback_redirect,
            "oauthCallbackMode": "desktop"
        })),
    )
    .await;
    assert_eq!(st_ex, StatusCode::OK);
    assert_eq!(exchanged["authenticated"], true);
    assert_eq!(exchanged["connection"]["status"], "ready");
    assert_eq!(
        exchanged["connection"]["config"]["oauthMeta"]["callbackMode"],
        "desktop"
    );
    assert_eq!(
        exchanged["connection"]["config"]["oauthMeta"]["subject"],
        "desktop-oauth-user@example.com"
    );

    // Replay of consumed single-use state must be rejected
    let (st_replay, err_replay) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate/callback"),
        &cookie,
        Some(json!({
            "state": loopback_state,
            "code": auth_code,
            "redirectUri": loopback_redirect,
            "oauthCallbackMode": "desktop"
        })),
    )
    .await;
    assert_eq!(st_replay, StatusCode::BAD_REQUEST);
    assert_eq!(err_replay["error"]["code"], "plugin_oauth_state_invalid");

    // 6. Full `botseat://app/v1/oauth/callback` deep-link desktop flow with PKCE verification
    let dl_redirect = "botseat://app/v1/oauth/callback";
    let dl_state = "desktop_deeplink_state_9876543210";
    let (st_dl_start, dl_started) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate"),
        &cookie,
        Some(json!({
            "authorizationEndpoint": format!("{provider_base}/oauth/authorize"),
            "tokenEndpoint": format!("{provider_base}/oauth/token"),
            "clientId": "desktop-client-id",
            "redirectUri": dl_redirect,
            "state": dl_state,
            "oauthCallbackMode": "desktop",
            "force": true
        })),
    )
    .await;
    assert_eq!(st_dl_start, StatusCode::OK);
    assert_eq!(dl_started["redirectUri"], dl_redirect);

    let dl_auth_resp = http
        .get(dl_started["authorizationUrl"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(dl_auth_resp.status(), StatusCode::TEMPORARY_REDIRECT);
    let dl_location = dl_auth_resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(dl_location.starts_with("botseat://app/v1/oauth/callback?"));
    let dl_parsed = url::Url::parse(&dl_location).unwrap();
    let dl_params: HashMap<String, String> = dl_parsed.query_pairs().into_owned().collect();
    let dl_code = dl_params.get("code").unwrap().clone();

    let (st_dl_ex, dl_exchanged) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate/callback"),
        &cookie,
        Some(json!({
            "state": dl_state,
            "code": dl_code,
            "redirectUri": dl_redirect,
            "oauthCallbackMode": "desktop"
        })),
    )
    .await;
    assert_eq!(st_dl_ex, StatusCode::OK);
    assert_eq!(dl_exchanged["authenticated"], true);
    assert_eq!(dl_exchanged["connection"]["status"], "ready");
    assert_eq!(provider_state.token_requests.lock().unwrap().len(), 2);

    // Stale scoped cancel must NOT downgrade a ready connection
    let (st_stale_cancel, stale_cancel_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate/cancel"),
        &cookie,
        Some(json!({
            "state": dl_state,
            "redirectUri": dl_redirect
        })),
    )
    .await;
    assert_eq!(st_stale_cancel, StatusCode::OK);
    assert_eq!(stale_cancel_res["cancelled"], false);
    let (st_status_after_stale, status_after_stale) = send_json(
        &app,
        Method::GET,
        &format!("/api/v0/plugin-connections/status?id={cid}"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_status_after_stale, StatusCode::OK);
    assert_eq!(status_after_stale["connections"][0]["status"], "ready");

    // 7. Provider denial (`error = access_denied`) cancels cleanly
    let deny_state = "desktop_deny_state_0123456789abcd";
    let (st_deny_start, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate"),
        &cookie,
        Some(json!({
            "authorizationEndpoint": format!("{provider_base}/oauth/authorize"),
            "tokenEndpoint": format!("{provider_base}/oauth/token"),
            "clientId": "desktop-client-id",
            "redirectUri": loopback_redirect,
            "state": deny_state,
            "oauthCallbackMode": "desktop",
            "force": true
        })),
    )
    .await;
    assert_eq!(st_deny_start, StatusCode::OK);

    let (st_deny_cb, deny_cb) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate/callback"),
        &cookie,
        Some(json!({
            "state": deny_state,
            "error": "access_denied",
            "redirectUri": loopback_redirect,
            "oauthCallbackMode": "desktop"
        })),
    )
    .await;
    assert_eq!(st_deny_cb, StatusCode::OK);
    assert_eq!(deny_cb["authenticated"], false);
    assert_eq!(deny_cb["cancelled"], true);
    assert_eq!(deny_cb["connection"]["status"], "disconnected");

    // 8. Explicit cancel with `{ state, redirectUri }` cleans up state
    let cancel_state = "desktop_cancel_state_0123456789ab";
    let (st_c_start, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate"),
        &cookie,
        Some(json!({
            "authorizationEndpoint": format!("{provider_base}/oauth/authorize"),
            "tokenEndpoint": format!("{provider_base}/oauth/token"),
            "clientId": "desktop-client-id",
            "redirectUri": loopback_redirect,
            "state": cancel_state,
            "oauthCallbackMode": "desktop",
            "force": true
        })),
    )
    .await;
    assert_eq!(st_c_start, StatusCode::OK);

    let (st_cancel, cancel_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate/cancel"),
        &cookie,
        Some(json!({
            "state": cancel_state,
            "redirectUri": loopback_redirect
        })),
    )
    .await;
    assert_eq!(st_cancel, StatusCode::OK);
    assert_eq!(cancel_res["cancelled"], true);
}

#[tokio::test]
async fn dynamic_mcp_oauth_discovery_dcr_and_tool_discovery_e2e() {
    // Spin up a local mock Notion-like Remote HTTP MCP + OAuth 2.1 DCR server
    #[derive(Default)]
    struct DynamicMockState {
        registered_clients: Mutex<Vec<Value>>,
        codes: Mutex<HashMap<String, IssuedAuthCode>>,
        token_requests: Mutex<Vec<HashMap<String, String>>>,
        mcp_calls: Mutex<Vec<String>>,
    }

    let mock_state = Arc::new(DynamicMockState::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");

    let b_probe = base.clone();
    let b_prm = base.clone();
    let b_as = base.clone();
    let b_iss = base.clone();

    let mock_router = Router::new()
        .route(
            "/mcp",
            get(move || {
                let b = b_probe.clone();
                async move {
                    let mut resp = StatusCode::UNAUTHORIZED.into_response();
                    let hdr = format!(
                        r#"Bearer realm="OAuth", resource_metadata="{b}/.well-known/oauth-protected-resource/mcp", scope="default""#
                    );
                    resp.headers_mut().insert(
                        header::WWW_AUTHENTICATE,
                        axum::http::HeaderValue::from_str(&hdr).unwrap(),
                    );
                    resp
                }
            })
            .post(
                |AxumState(st): AxumState<Arc<DynamicMockState>>,
                 headers: axum::http::HeaderMap,
                 Json(body): Json<Value>| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != "Bearer notion-dynamic-access-token" {
                        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "unauthorized" })))
                            .into_response();
                    }
                    let method = body
                        .get("method")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let id = body.get("id").cloned().unwrap_or(json!(1));
                    st.mcp_calls.lock().unwrap().push(method.clone());
                    let resp = match method.as_str() {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": "2025-03-26",
                                "serverInfo": { "name": "mock-notion-mcp", "version": "1.0.0" },
                                "capabilities": { "tools": {} }
                            }
                        }),
                        "notifications/initialized" => {
                            return StatusCode::ACCEPTED.into_response();
                        }
                        "tools/list" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [
                                    {
                                        "name": "notion-search",
                                        "description": "Search Notion pages and databases",
                                        "inputSchema": { "type": "object" },
                                        "annotations": { "readOnlyHint": true }
                                    }
                                ]
                            }
                        }),
                        _ => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": "method not found" }
                        }),
                    };
                    (StatusCode::OK, Json(resp)).into_response()
                },
            ),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(move || {
                let b = b_prm.clone();
                async move {
                    Json(json!({
                        "resource": b,
                        "authorization_servers": [b],
                        "scopes_supported": ["default"]
                    }))
                }
            }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(move || {
                let b = b_as.clone();
                async move {
                    Json(json!({
                        "issuer": b,
                        "authorization_endpoint": format!("{b}/authorize"),
                        "token_endpoint": format!("{b}/token"),
                        "registration_endpoint": format!("{b}/register"),
                        "token_endpoint_auth_methods_supported": ["none", "client_secret_post"],
                        "code_challenge_methods_supported": ["S256"]
                    }))
                }
            }),
        )
        .route(
            "/register",
            post(
                |AxumState(st): AxumState<Arc<DynamicMockState>>, Json(body): Json<Value>| async move {
                    st.registered_clients.lock().unwrap().push(body);
                    (
                        StatusCode::CREATED,
                        Json(json!({
                            "client_id": "notion-dcr-client-42",
                            "token_endpoint_auth_method": "none"
                        })),
                    )
                },
            ),
        )
        .route(
            "/authorize",
            get(move |AxumState(st): AxumState<Arc<DynamicMockState>>, Query(params): Query<HashMap<String, String>>| {
                let iss = b_iss.clone();
                async move {
                    let client_id = params.get("client_id").cloned().unwrap_or_default();
                    let redirect_uri = params.get("redirect_uri").cloned().unwrap_or_default();
                    let oauth_state = params.get("state").cloned().unwrap_or_default();
                    let code_challenge = params.get("code_challenge").cloned().unwrap_or_default();
                    let code = format!("dyn_code_{}", uuid::Uuid::new_v4().simple());
                    st.codes.lock().unwrap().insert(
                        code.clone(),
                        IssuedAuthCode {
                            client_id,
                            redirect_uri: redirect_uri.clone(),
                            code_challenge,
                        },
                    );
                    let mut loc = url::Url::parse(&redirect_uri).unwrap();
                    loc.query_pairs_mut()
                        .append_pair("code", &code)
                        .append_pair("state", &oauth_state)
                        .append_pair("iss", &iss);
                    Redirect::temporary(loc.as_str())
                }
            }),
        )
        .route(
            "/token",
            post(
                |AxumState(st): AxumState<Arc<DynamicMockState>>, Form(form): Form<HashMap<String, String>>| async move {
                    st.token_requests.lock().unwrap().push(form.clone());
                    let code = form.get("code").map(String::as_str).unwrap_or("");
                    let client_id = form.get("client_id").map(String::as_str).unwrap_or("");
                    let redirect_uri = form.get("redirect_uri").map(String::as_str).unwrap_or("");
                    let code_verifier = form.get("code_verifier").map(String::as_str).unwrap_or("");
                    let Some(issued) = st.codes.lock().unwrap().remove(code) else {
                        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" })))
                            .into_response();
                    };
                    let expected_challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .encode(Sha256::digest(code_verifier.as_bytes()));
                    if issued.client_id != client_id
                        || issued.redirect_uri != redirect_uri
                        || issued.code_challenge != expected_challenge
                        || form.contains_key("client_secret")
                    {
                        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" })))
                            .into_response();
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "access_token": "notion-dynamic-access-token",
                            "refresh_token": "notion-dynamic-refresh-token",
                            "token_type": "Bearer",
                            "expires_in": 3600
                        })),
                    )
                        .into_response()
                },
            ),
        )
        .with_state(mock_state.clone());

    let _srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let tmp = TempDir::new().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.public_url = Some("https://botseat.example.com".to_owned());
    let app = TestApp::with_config(cfg, tmp).await;
    let cookie = setup_owner_cookie(&app).await;

    // Install built-in Notion plugin and override MCP_URL in config to point to our local mock server
    let (st_inst, _) = send_json(
        &app,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "notion" })),
    )
    .await;
    assert!(st_inst.is_success());

    let (st_mgmt, mgmt) = send_json(
        &app,
        Method::GET,
        "/api/v0/plugin-management",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_mgmt, StatusCode::OK);
    let notion_inst = mgmt["installations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["plugin_key"] == "notion")
        .expect("notion installation");
    assert_eq!(
        notion_inst["manifest"]["connections"][0]["oauth"]["registration"], "dynamic",
        "manifest={}",
        notion_inst["manifest"]
    );

    let cid = mgmt["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plugin_key"] == "notion")
        .expect("notion connection")["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let (st_cfg, _) = send_json(
        &app,
        Method::PUT,
        &format!("/api/v0/plugin-connections/{cid}/configuration"),
        &cookie,
        Some(json!({
            "values": { "MCP_URL": format!("{base}/mcp") },
            "secrets": {}
        })),
    )
    .await;
    assert_eq!(st_cfg, StatusCode::OK);

    // Start OAuth with ZERO clientId and ZERO authorizationEndpoint (pure dynamic MCP OAuth)
    let loopback_redirect = "http://127.0.0.1:43912/callback";
    let desktop_state = "dynamic_notion_state_0123456789abcd";
    let (st_start, started) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate"),
        &cookie,
        Some(json!({
            "redirectUri": loopback_redirect,
            "state": desktop_state,
            "oauthCallbackMode": "desktop",
            "force": true
        })),
    )
    .await;
    assert_eq!(st_start, StatusCode::OK, "start failed: {started}");
    assert_eq!(started["state"], desktop_state);
    assert_eq!(started["oauthCallbackMode"], "desktop");
    let auth_url = started["authorizationUrl"].as_str().unwrap();
    let parsed_auth = url::Url::parse(auth_url).unwrap();
    let q: HashMap<String, String> = parsed_auth.query_pairs().into_owned().collect();
    assert_eq!(
        q.get("client_id").map(String::as_str),
        Some("notion-dcr-client-42")
    );
    assert_eq!(q.get("scope").map(String::as_str), Some("default"));
    assert_eq!(q.get("resource").map(String::as_str), Some(base.as_str()));
    assert_eq!(mock_state.registered_clients.lock().unwrap().len(), 1);

    // Simulate browser visit to mock provider /authorize -> capture 302 code & iss
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let auth_resp = http.get(auth_url).send().await.unwrap();
    assert!(auth_resp.status().is_redirection());
    let location = auth_resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    let cb_parsed = url::Url::parse(location).unwrap();
    let cb_q: HashMap<String, String> = cb_parsed.query_pairs().into_owned().collect();
    let code = cb_q.get("code").unwrap().clone();
    let iss = cb_q.get("iss").unwrap().clone();
    assert_eq!(iss, base);

    // Mismatched `iss` is rejected (RFC 9207) without breaking future valid starts
    let (st_bad_iss, bad_iss) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate/callback"),
        &cookie,
        Some(json!({
            "state": desktop_state,
            "code": code,
            "redirectUri": loopback_redirect,
            "oauthCallbackMode": "desktop",
            "iss": "https://evil.example.com"
        })),
    )
    .await;
    assert_eq!(st_bad_iss, StatusCode::BAD_REQUEST, "{bad_iss}");
    assert_eq!(bad_iss["error"]["code"], "plugin_oauth_issuer_invalid");

    // Re-start without `force` reuses the cached dynamic client (no second DCR call!)
    let desktop_state_2 = "dynamic_notion_state_second_0123456";
    let (st_start2, started2) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate"),
        &cookie,
        Some(json!({
            "redirectUri": loopback_redirect,
            "state": desktop_state_2,
            "oauthCallbackMode": "desktop",
            "force": false
        })),
    )
    .await;
    assert_eq!(st_start2, StatusCode::OK, "{started2}");
    assert_eq!(
        mock_state.registered_clients.lock().unwrap().len(),
        1,
        "cached dynamic client should be reused for matching redirect_uri & issuer"
    );

    let auth_resp_2 = http
        .get(started2["authorizationUrl"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    let loc2 = auth_resp_2
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    let cb_q2: HashMap<String, String> = url::Url::parse(loc2)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    let code2 = cb_q2.get("code").unwrap().clone();

    // Complete callback with valid `iss` -> exchanges token AND auto-discovers MCP tools
    let (st_cb, cb_res) = send_json(
        &app,
        Method::POST,
        &format!("/api/v0/plugin-connections/{cid}/authenticate/callback"),
        &cookie,
        Some(json!({
            "state": desktop_state_2,
            "code": code2,
            "redirectUri": loopback_redirect,
            "oauthCallbackMode": "desktop",
            "iss": base
        })),
    )
    .await;
    assert_eq!(st_cb, StatusCode::OK, "callback failed: {cb_res}");
    assert_eq!(cb_res["authenticated"], true);
    assert_eq!(cb_res["connection"]["status"], "ready");

    // Verify token request passed RFC 8707 `resource` and NO `client_secret`
    let token_reqs = mock_state.token_requests.lock().unwrap();
    assert_eq!(token_reqs.len(), 1);
    assert_eq!(
        token_reqs[0].get("resource").map(String::as_str),
        Some(base.as_str())
    );
    assert!(!token_reqs[0].contains_key("client_secret"));

    // Verify MCP initialize + tools/list ran automatically and populated `tool_snapshot`
    let mcp_calls = mock_state.mcp_calls.lock().unwrap();
    assert!(mcp_calls.iter().any(|m| m == "initialize"));
    assert!(mcp_calls.iter().any(|m| m == "tools/list"));
    let tools = cb_res["connection"]["config"]["tool_snapshot"]
        .as_array()
        .expect("tool_snapshot should be populated");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "notion-search");
}
