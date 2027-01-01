//! Ephemeral PG17 integration tests for worker-side OAuth token upkeep on remote HTTP MCP
//! connections (Notion-style short-lived access tokens with rotating refresh tokens):
//! - a provider 401 refreshes the token once and retries the Bot tool call;
//! - an access token about to expire is refreshed before the call;
//! - only a rejected refresh token (`invalid_grant`) moves the connection to `needs_auth`;
//! - a temporarily failing token endpoint keeps the grant and the `ready` status;
//! - concurrent callers refresh once under the connection row lock (rotated refresh token is
//!   never reused);
//! - background tool discovery recovers from a 401 instead of asking the user to sign in.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, PasswordAlgo, PluginConnectionStatus, SpaceType,
};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, PluginConnection, User};
use botseat_db::{
    BotRepo, IdentityRepo, PgPoolFactory, Spec010PluginRepo, run_migrations,
    validate_test_database_url,
};
use botseat_worker::AgentTurnConfig;
use botseat_worker::plugins::{DbPluginToolBridge, PluginToolBridge, Spec010BackgroundCoordinator};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

const AUTH_SECRET: &[u8] = b"oauth-refresh-worker-test-secret-32b";

async fn isolated_pg_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_oauth_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    run_migrations(&pool).await.unwrap();
    pool
}

async fn seed_owner_and_bot(pool: &PgPool) -> (String, Uuid) {
    let now = Utc::now();
    let owner_id = "oauth-refresh-owner".to_owned();
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: owner_id.clone(),
            username: Some(owner_id.clone()),
            display_name: Some("Owner".to_owned()),
            email: Some(format!("{owner_id}@example.com")),
            account_source: "local".to_owned(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let bot_id = new_uuid_v7();
    BotRepo::new(pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner_id.clone(),
            name: "Business".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: false,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "none".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "all".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();
    (owner_id, bot_id)
}

/// Mock Notion: an MCP endpoint that accepts only the latest issued access token, and a token
/// endpoint that rotates the refresh token on every successful refresh.
#[derive(Clone)]
struct MockNotion {
    valid_access: Arc<std::sync::Mutex<String>>,
    valid_refresh: Arc<tokio::sync::Mutex<String>>,
    issued: Arc<AtomicUsize>,
    token_calls: Arc<AtomicUsize>,
    rejected_mcp_requests: Arc<AtomicUsize>,
    token_status: Arc<std::sync::Mutex<StatusCode>>,
}

impl MockNotion {
    fn new(valid_access: &str, valid_refresh: &str) -> Self {
        Self {
            valid_access: Arc::new(std::sync::Mutex::new(valid_access.to_owned())),
            valid_refresh: Arc::new(tokio::sync::Mutex::new(valid_refresh.to_owned())),
            issued: Arc::new(AtomicUsize::new(0)),
            token_calls: Arc::new(AtomicUsize::new(0)),
            rejected_mcp_requests: Arc::new(AtomicUsize::new(0)),
            token_status: Arc::new(std::sync::Mutex::new(StatusCode::OK)),
        }
    }

    fn current_access(&self) -> String {
        self.valid_access.lock().unwrap().clone()
    }
}

async fn mock_mcp(
    State(mock): State<MockNotion>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let expected = format!("Bearer {}", mock.current_access());
    let presented = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    if presented != expected {
        mock.rejected_mcp_requests.fetch_add(1, Ordering::SeqCst);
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
        "tools/list" => json!({
            "tools": [{
                "name": "notion-fetch",
                "description": "Fetch a Notion page",
                "inputSchema": {"type": "object", "properties": {}},
                "annotations": {"readOnlyHint": true}
            }]
        }),
        "tools/call" => json!({"content": [{"type": "text", "text": "member-ledger-page"}]}),
        _ => json!({}),
    };
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

async fn mock_token(State(mock): State<MockNotion>, form: String) -> Response {
    mock.token_calls.fetch_add(1, Ordering::SeqCst);
    // Hold the rotation lock across a delay so unsynchronized concurrent refreshes would
    // present an already-rotated refresh token.
    let mut valid_refresh = mock.valid_refresh.lock().await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let status = *mock.token_status.lock().unwrap();
    if status != StatusCode::OK {
        return (status, Json(json!({"error": "temporarily_unavailable"}))).into_response();
    }
    let presented = url::form_urlencoded::parse(form.as_bytes())
        .find(|(k, _)| k == "refresh_token")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    if presented != *valid_refresh {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "invalid_grant", "error_description": "refresh token revoked"})),
        )
            .into_response();
    }
    let n = mock.issued.fetch_add(1, Ordering::SeqCst) + 1;
    let access = format!("access-{n}");
    let refresh = format!("refresh-{n}");
    *mock.valid_access.lock().unwrap() = access.clone();
    *valid_refresh = refresh.clone();
    Json(json!({
        "access_token": access,
        "refresh_token": refresh,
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

async fn seed_notion_connection(
    pool: &PgPool,
    owner_id: &str,
    base: &str,
    access: &str,
    refresh: &str,
    expires_at: DateTime<Utc>,
    with_tool_snapshot: bool,
) -> Uuid {
    let repo = Spec010PluginRepo::new(pool.clone());
    let id = new_uuid_v7();
    let mut config = json!({
        "ownerUserId": owner_id,
        "url": format!("{base}/mcp"),
        "oauthMeta": {
            "tokenEndpoint": format!("{base}/token"),
            "tokenEndpointAuthMethod": "none",
            "clientId": "client-test",
            "resource": format!("{base}/mcp")
        }
    });
    if with_tool_snapshot {
        config["tool_snapshot"] = json!([{
            "name": "notion-fetch",
            "description": "Fetch a Notion page",
            "inputSchema": {"type": "object"},
            "annotations": {"readOnlyHint": true}
        }]);
    }
    let now = Utc::now();
    repo.insert_connection(&PluginConnection {
        id,
        plugin_key: "notion".to_owned(),
        account_label: "Workspace".to_owned(),
        status: PluginConnectionStatus::Ready,
        config,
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
    repo.set_connection_secrets(
        id,
        AUTH_SECRET,
        &json!({
            "access_token": access,
            "refresh_token": refresh,
            "oauth": {
                "accessToken": access,
                "access_token": access,
                "refreshToken": refresh,
                "refresh_token": refresh,
                "expiresAt": expires_at.to_rfc3339()
            }
        }),
    )
    .await
    .unwrap();
    id
}

async fn stored(pool: &PgPool, id: Uuid) -> (PluginConnection, Value) {
    let repo = Spec010PluginRepo::new(pool.clone());
    let conn = repo.get_connection(id).await.unwrap().unwrap();
    let secrets = repo
        .decrypt_connection_secrets(&conn, AUTH_SECRET)
        .await
        .unwrap();
    (conn, secrets)
}

fn bridge(pool: &PgPool, owner_id: &str) -> DbPluginToolBridge {
    DbPluginToolBridge::new(
        pool.clone(),
        AUTH_SECRET.to_vec(),
        owner_id.to_owned(),
        SpaceType::Personal,
        None,
    )
}

fn turn_cfg(bot_id: Uuid) -> AgentTurnConfig {
    AgentTurnConfig {
        bot_id: bot_id.to_string(),
        ..AgentTurnConfig::default()
    }
}

#[tokio::test]
async fn provider_401_refreshes_token_once_and_retries_tool_call() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    // The provider already revoked access-0 although its recorded expiry is still ahead.
    let mock = MockNotion::new("not-yet-issued", "refresh-0");
    let base = spawn_mock(mock.clone()).await;
    let conn_id = seed_notion_connection(
        &pool,
        &owner_id,
        &base,
        "access-0",
        "refresh-0",
        Utc::now() + Duration::minutes(30),
        true,
    )
    .await;

    let out = bridge(&pool, &owner_id)
        .execute_plugin_tool(
            "call-notion-401",
            &format!("notion@{conn_id}:notion-fetch"),
            &json!({}),
            &turn_cfg(bot_id),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(out.contains("member-ledger-page"), "{out}");
    assert_eq!(mock.token_calls.load(Ordering::SeqCst), 1);

    let (conn, secrets) = stored(&pool, conn_id).await;
    assert_eq!(conn.status, PluginConnectionStatus::Ready);
    assert_eq!(secrets["access_token"], "access-1");
    assert_eq!(secrets["oauth"]["refreshToken"], "refresh-1");
    assert_eq!(secrets["oauth"]["refresh_token"], "refresh-1");
}

#[tokio::test]
async fn expiring_token_is_refreshed_before_the_call() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let mock = MockNotion::new("access-0", "refresh-0");
    let base = spawn_mock(mock.clone()).await;
    // Authorized yesterday: the one-hour access token expired long ago.
    let conn_id = seed_notion_connection(
        &pool,
        &owner_id,
        &base,
        "access-0",
        "refresh-0",
        Utc::now() - Duration::hours(20),
        true,
    )
    .await;
    // The provider has expired access-0 too.
    *mock.valid_access.lock().unwrap() = "expired".to_owned();

    let out = bridge(&pool, &owner_id)
        .execute_plugin_tool(
            "call-notion-expired",
            &format!("notion@{conn_id}:notion-fetch"),
            &json!({}),
            &turn_cfg(bot_id),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(out.contains("member-ledger-page"), "{out}");
    assert_eq!(mock.token_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        mock.rejected_mcp_requests.load(Ordering::SeqCst),
        0,
        "the expired token must not be sent to the provider"
    );
    let (conn, secrets) = stored(&pool, conn_id).await;
    assert_eq!(conn.status, PluginConnectionStatus::Ready);
    assert_eq!(secrets["access_token"], "access-1");
}

#[tokio::test]
async fn rejected_refresh_token_moves_connection_to_needs_auth() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let mock = MockNotion::new("not-yet-issued", "refresh-current");
    let base = spawn_mock(mock.clone()).await;
    let conn_id = seed_notion_connection(
        &pool,
        &owner_id,
        &base,
        "access-0",
        "refresh-revoked",
        Utc::now() + Duration::minutes(30),
        true,
    )
    .await;

    let err = bridge(&pool, &owner_id)
        .execute_plugin_tool(
            "call-notion-revoked",
            &format!("notion@{conn_id}:notion-fetch"),
            &json!({}),
            &turn_cfg(bot_id),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "mcp_transport_error");

    let (conn, secrets) = stored(&pool, conn_id).await;
    assert_eq!(conn.status, PluginConnectionStatus::NeedsAuth);
    let last_error = conn.last_error.unwrap_or_default();
    assert!(last_error.contains("invalid_grant"), "{last_error}");
    assert!(!last_error.contains("refresh-revoked"), "{last_error}");
    // A failed refresh keeps the stored grant untouched.
    assert_eq!(secrets["refresh_token"], "refresh-revoked");
}

#[tokio::test]
async fn temporary_token_endpoint_failure_keeps_grant_and_ready_status() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let mock = MockNotion::new("not-yet-issued", "refresh-0");
    *mock.token_status.lock().unwrap() = StatusCode::SERVICE_UNAVAILABLE;
    let base = spawn_mock(mock.clone()).await;
    let conn_id = seed_notion_connection(
        &pool,
        &owner_id,
        &base,
        "access-0",
        "refresh-0",
        Utc::now() + Duration::minutes(30),
        true,
    )
    .await;

    let err = bridge(&pool, &owner_id)
        .execute_plugin_tool(
            "call-notion-503",
            &format!("notion@{conn_id}:notion-fetch"),
            &json!({}),
            &turn_cfg(bot_id),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "plugin_token_refresh_failed");

    let (conn, secrets) = stored(&pool, conn_id).await;
    assert_eq!(conn.status, PluginConnectionStatus::Ready);
    assert_eq!(secrets["refresh_token"], "refresh-0");

    // Once the provider recovers, the next call refreshes and succeeds.
    *mock.token_status.lock().unwrap() = StatusCode::OK;
    let out = bridge(&pool, &owner_id)
        .execute_plugin_tool(
            "call-notion-503-retry",
            &format!("notion@{conn_id}:notion-fetch"),
            &json!({}),
            &turn_cfg(bot_id),
        )
        .await
        .unwrap()
        .unwrap();
    assert!(out.contains("member-ledger-page"), "{out}");
}

#[tokio::test]
async fn concurrent_calls_refresh_once_under_the_row_lock() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let mock = MockNotion::new("expired", "refresh-0");
    let base = spawn_mock(mock.clone()).await;
    let conn_id = seed_notion_connection(
        &pool,
        &owner_id,
        &base,
        "access-0",
        "refresh-0",
        Utc::now() - Duration::minutes(5),
        true,
    )
    .await;

    let tool = format!("notion@{conn_id}:notion-fetch");
    let calls = (0..4).map(|i| {
        let pool = pool.clone();
        let owner_id = owner_id.clone();
        let tool = tool.clone();
        async move {
            bridge(&pool, &owner_id)
                .execute_plugin_tool(
                    &format!("call-notion-concurrent-{i}"),
                    &tool,
                    &json!({}),
                    &turn_cfg(bot_id),
                )
                .await
        }
    });
    for res in futures_util::future::join_all(calls).await {
        let out = res.unwrap().unwrap();
        assert!(out.contains("member-ledger-page"), "{out}");
    }
    assert_eq!(
        mock.token_calls.load(Ordering::SeqCst),
        1,
        "the rotated refresh token must be used exactly once"
    );
    let (conn, secrets) = stored(&pool, conn_id).await;
    assert_eq!(conn.status, PluginConnectionStatus::Ready);
    assert_eq!(secrets["refresh_token"], "refresh-1");
}

#[tokio::test]
async fn background_discovery_recovers_from_401_instead_of_needs_auth() {
    let pool = isolated_pg_pool().await;
    let (owner_id, _) = seed_owner_and_bot(&pool).await;
    let mock = MockNotion::new("not-yet-issued", "refresh-0");
    let base = spawn_mock(mock.clone()).await;
    let conn_id = seed_notion_connection(
        &pool,
        &owner_id,
        &base,
        "access-0",
        "refresh-0",
        Utc::now() + Duration::minutes(30),
        false,
    )
    .await;

    let coord = Spec010BackgroundCoordinator::new(
        pool.clone(),
        "oauth-refresh-test-worker",
        AUTH_SECRET.to_vec(),
    )
    .with_event_poll_interval_enforced(false);

    // Pass 1: tool discovery hits 401, refreshes the token, and keeps the connection ready.
    coord.run_periodic_pass().await.unwrap();
    let (conn, secrets) = stored(&pool, conn_id).await;
    assert_eq!(conn.status, PluginConnectionStatus::Ready);
    assert_eq!(secrets["access_token"], "access-1");

    // Pass 2: discovery succeeds with the refreshed token.
    coord.run_periodic_pass().await.unwrap();
    let (conn, _) = stored(&pool, conn_id).await;
    assert_eq!(conn.status, PluginConnectionStatus::Ready);
    let snapshot = conn.config["tool_snapshot"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(snapshot.len(), 1, "{:?}", conn.config);
    assert_eq!(snapshot[0]["name"], "notion-fetch");
    assert_eq!(mock.token_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn revoked_grant_stops_background_refresh_attempts() {
    let pool = isolated_pg_pool().await;
    let (owner_id, _) = seed_owner_and_bot(&pool).await;
    let mock = MockNotion::new("expired", "refresh-current");
    let base = spawn_mock(mock.clone()).await;
    // Expired access token and a refresh token the provider has revoked.
    let conn_id = seed_notion_connection(
        &pool,
        &owner_id,
        &base,
        "access-0",
        "refresh-revoked",
        Utc::now() - Duration::hours(2),
        true,
    )
    .await;

    let coord = Spec010BackgroundCoordinator::new(
        pool.clone(),
        "oauth-refresh-test-worker",
        AUTH_SECRET.to_vec(),
    )
    .with_event_poll_interval_enforced(false);

    // Pass 1: the refresh before use is rejected, so the user is asked to sign in again.
    coord.run_periodic_pass().await.unwrap();
    let (conn, _) = stored(&pool, conn_id).await;
    assert_eq!(conn.status, PluginConnectionStatus::NeedsAuth);
    assert!(
        conn.last_error
            .as_deref()
            .unwrap_or_default()
            .contains("invalid_grant"),
        "{:?}",
        conn.last_error
    );
    let disconnected: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM events WHERE topic = 'plugin.connection.disconnected' AND entity_id = $1",
    )
    .bind(conn_id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(disconnected, 1);

    // Later passes skip the connection instead of presenting the dead grant every few seconds.
    coord.run_periodic_pass().await.unwrap();
    coord.run_periodic_pass().await.unwrap();
    assert_eq!(mock.token_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn non_oauth_bearer_connection_still_needs_auth_immediately_on_401() {
    let pool = isolated_pg_pool().await;
    let (owner_id, bot_id) = seed_owner_and_bot(&pool).await;
    let mock = MockNotion::new("not-yet-issued", "refresh-0");
    let base = spawn_mock(mock.clone()).await;
    let conn_id = seed_notion_connection(
        &pool,
        &owner_id,
        &base,
        "access-0",
        "refresh-0",
        Utc::now() + Duration::minutes(30),
        true,
    )
    .await;
    // A static bearer token connection: no OAuth token endpoint was recorded at sign-in.
    sqlx::query("UPDATE plugin_connections SET config = config - 'oauthMeta' WHERE id = $1")
        .bind(conn_id)
        .execute(&pool)
        .await
        .unwrap();

    let err = bridge(&pool, &owner_id)
        .execute_plugin_tool(
            "call-bearer-401",
            &format!("notion@{conn_id}:notion-fetch"),
            &json!({}),
            &turn_cfg(bot_id),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code(), "mcp_transport_error");
    let (conn, _) = stored(&pool, conn_id).await;
    assert_eq!(conn.status, PluginConnectionStatus::NeedsAuth);
    assert_eq!(mock.token_calls.load(Ordering::SeqCst), 0);
}
