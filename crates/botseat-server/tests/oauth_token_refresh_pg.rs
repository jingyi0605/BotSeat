//! Ephemeral PG17 integration tests for server-side OAuth token upkeep on remote HTTP MCP
//! connections (Notion-style rotating refresh tokens) through `POST
//! /api/plugin-connections/{id}/invoke`:
//! - a provider 401 refreshes the token once under the row lock and retries the call;
//! - a rejected refresh token returns `424 storage_auth_expired` and moves the connection to
//!   `needs_auth`.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use botseat_core::enums::{PasswordAlgo, PluginConnectionStatus};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{PluginConnection, User};
use botseat_db::{IdentityRepo, Spec010PluginRepo};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

use common::TestApp;

const OWNER_ID: &str = "owner-oauth-refresh-srv";

async fn login_owner(app: &TestApp) -> String {
    let now = Utc::now();
    let pwd_hash = botseat_db::hash_password_argon2id("StrongPass!2026").unwrap();
    IdentityRepo::new(app.pool.clone())
        .upsert_user(&User {
            id: OWNER_ID.to_owned(),
            username: Some("oauthowner".to_owned()),
            display_name: Some("OAuth Owner".to_owned()),
            email: Some("oauthowner@example.com".to_owned()),
            account_source: "local".to_owned(),
            password_hash: Some(pwd_hash),
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({"username": "oauthowner", "password": "StrongPass!2026"}))
                .unwrap(),
        ))
        .unwrap();
    let resp = botseat_server::build_app(app.state.clone())
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    resp.headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn invoke(app: &TestApp, cookie: &str, conn_id: Uuid, call_id: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/plugin-connections/{conn_id}/invoke"))
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "callId": call_id,
                "toolName": "notion-fetch",
                "arguments": {}
            }))
            .unwrap(),
        ))
        .unwrap();
    let resp = botseat_server::build_app(app.state.clone())
        .oneshot(req)
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({})),
    )
}

/// Mock Notion: MCP endpoint accepting only the latest issued access token, and a token endpoint
/// rotating the refresh token on every successful refresh.
#[derive(Clone)]
struct MockNotion {
    valid_access: Arc<std::sync::Mutex<String>>,
    valid_refresh: Arc<std::sync::Mutex<String>>,
    token_calls: Arc<AtomicUsize>,
}

async fn mock_mcp(
    State(mock): State<MockNotion>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let expected = format!("Bearer {}", mock.valid_access.lock().unwrap());
    let presented = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if presented != expected {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid_token"})),
        )
            .into_response();
    }
    let id = body.get("id").cloned().unwrap_or(json!(1));
    let result = match body.get("method").and_then(Value::as_str).unwrap_or("") {
        "initialize" => json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "mock-notion", "version": "1.0.0"}
        }),
        "tools/call" => json!({"content": [{"type": "text", "text": "member-ledger-page"}]}),
        _ => json!({}),
    };
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

async fn mock_token(State(mock): State<MockNotion>, form: String) -> Response {
    mock.token_calls.fetch_add(1, Ordering::SeqCst);
    let presented = url::form_urlencoded::parse(form.as_bytes())
        .find(|(k, _)| k == "refresh_token")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    let mut valid_refresh = mock.valid_refresh.lock().unwrap();
    if presented != *valid_refresh {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_grant"})),
        )
            .into_response();
    }
    *mock.valid_access.lock().unwrap() = "access-1".to_owned();
    *valid_refresh = "refresh-1".to_owned();
    Json(json!({
        "access_token": "access-1",
        "refresh_token": "refresh-1",
        "token_type": "bearer",
        "expires_in": 3600
    }))
    .into_response()
}

async fn spawn_mock(mock: MockNotion) -> String {
    let app = Router::new()
        .route("/mcp", post(mock_mcp))
        .route("/token", post(mock_token))
        .with_state(mock);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn seed_notion_connection(app: &TestApp, base: &str, refresh: &str) -> Uuid {
    let repo = Spec010PluginRepo::new(app.pool.clone());
    let id = new_uuid_v7();
    let now = Utc::now();
    repo.insert_connection(&PluginConnection {
        id,
        plugin_key: "notion".to_owned(),
        account_label: "Workspace".to_owned(),
        status: PluginConnectionStatus::Ready,
        config: json!({
            "ownerUserId": OWNER_ID,
            "url": format!("{base}/mcp"),
            "oauthMeta": {
                "tokenEndpoint": format!("{base}/token"),
                "tokenEndpointAuthMethod": "none",
                "clientId": "client-test"
            },
            "tool_snapshot": [{
                "name": "notion-fetch",
                "description": "Fetch a Notion page",
                "inputSchema": {"type": "object"},
                "annotations": {"readOnlyHint": true}
            }]
        }),
        secrets_enc: None,
        device_link_state: None,
        poll_lease_owner: None,
        poll_lease_expires_at: None,
        last_error: None,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    // The recorded expiry is still ahead, but the provider already rejects access-0.
    let expires_at = (now + Duration::minutes(30)).to_rfc3339();
    repo.set_connection_secrets(
        id,
        &app.state.config.auth_secret,
        &json!({
            "access_token": "access-0",
            "refresh_token": refresh,
            "oauth": {
                "accessToken": "access-0",
                "refreshToken": refresh,
                "expiresAt": expires_at
            }
        }),
    )
    .await
    .unwrap();
    id
}

async fn stored(app: &TestApp, id: Uuid) -> (PluginConnection, Value) {
    let repo = Spec010PluginRepo::new(app.pool.clone());
    let conn = repo.get_connection(id).await.unwrap().unwrap();
    let secrets = repo
        .decrypt_connection_secrets(&conn, &app.state.config.auth_secret)
        .await
        .unwrap();
    (conn, secrets)
}

#[tokio::test]
async fn invoke_refreshes_rejected_token_and_retries() {
    let app = TestApp::new_personal().await;
    let cookie = login_owner(&app).await;
    let mock = MockNotion {
        valid_access: Arc::new(std::sync::Mutex::new("not-yet-issued".to_owned())),
        valid_refresh: Arc::new(std::sync::Mutex::new("refresh-0".to_owned())),
        token_calls: Arc::new(AtomicUsize::new(0)),
    };
    let base = spawn_mock(mock.clone()).await;
    let conn_id = seed_notion_connection(&app, &base, "refresh-0").await;

    let (status, body) = invoke(&app, &cookie, conn_id, "call-srv-oauth-401").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"]["content"][0]["text"], "member-ledger-page");
    assert_eq!(mock.token_calls.load(Ordering::SeqCst), 1);

    let (conn, secrets) = stored(&app, conn_id).await;
    assert_eq!(conn.status, PluginConnectionStatus::Ready);
    assert_eq!(secrets["access_token"], "access-1");
    assert_eq!(secrets["oauth"]["refreshToken"], "refresh-1");
}

#[tokio::test]
async fn invoke_with_revoked_grant_requires_reauthorization() {
    let app = TestApp::new_personal().await;
    let cookie = login_owner(&app).await;
    let mock = MockNotion {
        valid_access: Arc::new(std::sync::Mutex::new("not-yet-issued".to_owned())),
        valid_refresh: Arc::new(std::sync::Mutex::new("refresh-current".to_owned())),
        token_calls: Arc::new(AtomicUsize::new(0)),
    };
    let base = spawn_mock(mock.clone()).await;
    let conn_id = seed_notion_connection(&app, &base, "refresh-revoked").await;

    let (status, body) = invoke(&app, &cookie, conn_id, "call-srv-oauth-revoked").await;
    assert_eq!(status, StatusCode::FAILED_DEPENDENCY, "{body}");
    assert_eq!(body["error"]["code"], "storage_auth_expired");

    let (conn, secrets) = stored(&app, conn_id).await;
    assert_eq!(conn.status, PluginConnectionStatus::NeedsAuth);
    assert!(
        conn.last_error
            .as_deref()
            .unwrap_or_default()
            .contains("invalid_grant"),
        "{:?}",
        conn.last_error
    );
    assert_eq!(secrets["refresh_token"], "refresh-revoked");
}
