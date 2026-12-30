//! Spec 014.1 PG17 integration tests for route-aware push delivery:
//! - default `local_only` route skips APNs/FCM, delivers `local_stream` events and UnifiedPush
//! - relay route registers the instance, sends ciphertext only, re-registers on 401
//! - `terms_outdated` pauses relay delivery; devices without a payload key never use the relay
//! - UnifiedPush `410` disables the device
//! - bot messages enqueue push outbox rows for the bot owner

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use botseat_core::ids::{new_id_string, new_uuid_v7};
use botseat_core::push::open;
use botseat_db::{PgPoolFactory, encrypt_secret, run_migrations, validate_test_database_url};
use botseat_worker::PushNotificationDispatcher;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

const AUTH_SECRET: &[u8] = b"spec0141-test-auth-secret-0123456789abcdef";
const PAYLOAD_KEY: [u8; 32] = [42u8; 32];
const SECRET_BODY: &str = "Quarterly numbers are ready for review";

#[derive(Default)]
struct MockState {
    registrations: Vec<Value>,
    pushes: Vec<(String, Value)>,
    /// Scripted `/v1/push` responses; when empty, respond `delivered`.
    push_script: Vec<(u16, Value)>,
    up_status: u16,
    up_bodies: Vec<String>,
    issued: usize,
}

type Shared = Arc<Mutex<MockState>>;

async fn register(State(st): State<Shared>, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let mut st = st.lock().unwrap();
    st.registrations.push(body);
    st.issued += 1;
    let n = st.issued;
    (
        StatusCode::CREATED,
        Json(json!({ "instanceId": format!("inst-{n}"), "instanceToken": format!("token-{n}") })),
    )
}

async fn push(
    State(st): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let mut st = st.lock().unwrap();
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    st.pushes.push((auth, body));
    if st.push_script.is_empty() {
        return (StatusCode::OK, Json(json!({ "result": "delivered" })));
    }
    let (code, body) = st.push_script.remove(0);
    (StatusCode::from_u16(code).unwrap(), Json(body))
}

async fn unifiedpush(State(st): State<Shared>, body: String) -> StatusCode {
    let mut st = st.lock().unwrap();
    st.up_bodies.push(body);
    StatusCode::from_u16(if st.up_status == 0 { 201 } else { st.up_status }).unwrap()
}

async fn start_mock() -> (String, Shared) {
    let state: Shared = Arc::new(Mutex::new(MockState::default()));
    let app = Router::new()
        .route("/v1/instances", post(register))
        .route("/v1/push", post(push))
        .route("/up/{id}", post(unifiedpush))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), state)
}

async fn isolated_pool() -> PgPool {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_relay_{}", &suffix[..12]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut parsed = base_url.rsplit_once('/').unwrap().0.to_owned();
    parsed.push('/');
    parsed.push_str(&db_name);
    let pool = PgPoolFactory::connect_test(&parsed).await.unwrap();
    run_migrations(&pool).await.unwrap();
    pool
}

fn scope() -> String {
    "c".repeat(64)
}

async fn seed_user(pool: &PgPool) -> String {
    let user_id = new_id_string();
    sqlx::query("INSERT INTO users (id, username) VALUES ($1, $2)")
        .bind(&user_id)
        .bind(format!("u{}", &user_id[..8]))
        .execute(pool)
        .await
        .unwrap();
    user_id
}

#[allow(clippy::too_many_arguments)]
async fn seed_device(
    pool: &PgPool,
    user_id: &str,
    installation_id: &str,
    platform: &str,
    provider: &str,
    token: &str,
    with_key: bool,
) -> Uuid {
    let id = new_uuid_v7();
    let key_enc = with_key.then(|| encrypt_secret(AUTH_SECRET, &PAYLOAD_KEY).unwrap());
    sqlx::query(
        r#"
        INSERT INTO push_devices (
            id, user_id, installation_id, platform, provider, token, auth_required,
            apns_environment, apns_topic, active, notification_scope, payload_key_enc, payload_key_version
        )
        VALUES ($1, $2, $3, $4, $5, $6, false, $7, $8, true, $9, $10, $11)
        "#,
    )
    .bind(id)
    .bind(user_id)
    .bind(installation_id)
    .bind(platform)
    .bind(provider)
    .bind(token)
    .bind((provider == "apns").then_some("production"))
    .bind((provider == "apns").then_some("dev.botseat.mobile"))
    .bind(scope())
    .bind(key_enc)
    .bind(with_key.then_some(1))
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn enqueue_message(pool: &PgPool, user_id: &str) -> Uuid {
    let id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO outbox_deliveries (id, channel_key, topic, payload, status, attempts, available_at)
        VALUES ($1, 'push', 'push.notification', $2, 'pending', 0, now())
        "#,
    )
    .bind(id)
    .bind(json!({
        "userId": user_id,
        "kind": "message",
        "title": "Research Bot",
        "body": SECRET_BODY,
        "isFinal": true,
        "data": { "messageId": "0193f2b4-0000-7000-8000-000000000002" }
    }))
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn device_state(pool: &PgPool, id: Uuid) -> (bool, Option<String>) {
    let row: (bool, Option<String>) =
        sqlx::query_as("SELECT active, last_delivery_result FROM push_devices WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
    row
}

async fn set_route(pool: &PgPool, value: Value) {
    sqlx::query(
        r#"
        INSERT INTO system_settings (namespace, value) VALUES ('push_route', $1)
        ON CONFLICT (namespace) DO UPDATE SET value = EXCLUDED.value
        "#,
    )
    .bind(value)
    .execute(pool)
    .await
    .unwrap();
}

async fn route_value(pool: &PgPool) -> Value {
    sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = 'push_route'")
        .fetch_one(pool)
        .await
        .unwrap()
}

fn dispatcher(pool: &PgPool, relay_url: &str) -> PushNotificationDispatcher {
    PushNotificationDispatcher::new(pool.clone(), None, None)
        .with_auth_secret(AUTH_SECRET.to_vec())
        .with_relay_url_override(Some(relay_url.to_owned()))
}

fn decrypt_enc(enc: &str) -> Value {
    serde_json::to_value(open(&PAYLOAD_KEY, 1, &scope(), enc).unwrap()).unwrap()
}

#[tokio::test]
async fn local_only_default_skips_vendor_channels_and_delivers_local_channels() {
    let pool = isolated_pool().await;
    let (base, mock) = start_mock().await;
    let user = seed_user(&pool).await;
    let ios = seed_device(
        &pool,
        &user,
        "ios-install-01",
        "ios",
        "apns",
        &"a".repeat(64),
        true,
    )
    .await;
    let local = seed_device(
        &pool,
        &user,
        "android-local-01",
        "android",
        "local_stream",
        "local:android-local-01",
        true,
    )
    .await;
    let up = seed_device(
        &pool,
        &user,
        "android-up-0001",
        "android",
        "unifiedpush",
        &format!("{base}/up/1"),
        true,
    )
    .await;
    enqueue_message(&pool, &user).await;

    let report = dispatcher(&pool, &base).drain().await.unwrap();
    assert_eq!(report.delivered, 1);

    assert_eq!(device_state(&pool, ios).await.1.as_deref(), Some("skipped"));
    assert_eq!(
        device_state(&pool, local).await.1.as_deref(),
        Some("delivered")
    );
    assert_eq!(
        device_state(&pool, up).await.1.as_deref(),
        Some("delivered")
    );

    {
        let st = mock.lock().unwrap();
        assert!(
            st.registrations.is_empty() && st.pushes.is_empty(),
            "local_only must not call the relay"
        );
        assert_eq!(st.up_bodies.len(), 1);
        let up_body = &st.up_bodies[0];
        assert!(
            !up_body.contains(SECRET_BODY),
            "UnifiedPush body must be ciphertext"
        );
        let parsed: Value = serde_json::from_str(up_body).unwrap();
        assert_eq!(
            decrypt_enc(parsed["enc"].as_str().unwrap())["body"],
            SECRET_BODY
        );
    }

    let ev: (Option<String>, Value) = sqlx::query_as(
        "SELECT entity_id, payload FROM events WHERE topic = 'notification.deliver'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(ev.0.as_deref(), Some(user.as_str()));
    assert_eq!(ev.1["installationId"], "android-local-01");
    assert_eq!(ev.1["notification"]["body"], SECRET_BODY);
}

#[tokio::test]
async fn relay_route_registers_sends_ciphertext_and_reregisters_on_401() {
    let pool = isolated_pool().await;
    let (base, mock) = start_mock().await;
    set_route(&pool, json!({ "mode": "relay", "termsAcceptedVersion": 1 })).await;
    let user = seed_user(&pool).await;
    let ios = seed_device(
        &pool,
        &user,
        "ios-install-02",
        "ios",
        "apns",
        &"b".repeat(64),
        true,
    )
    .await;
    let legacy = seed_device(
        &pool,
        &user,
        "android-fcm-legacy",
        "android",
        "fcm",
        "legacy-fcm-token-000000000",
        false,
    )
    .await;

    enqueue_message(&pool, &user).await;
    let d = dispatcher(&pool, &base);
    d.drain().await.unwrap();

    {
        let st = mock.lock().unwrap();
        assert_eq!(st.registrations.len(), 1);
        assert_eq!(st.registrations[0]["acceptedTermsVersion"], 1);
        assert_eq!(
            st.pushes.len(),
            1,
            "device without payload key must not use the relay"
        );
        let (auth, body) = &st.pushes[0];
        assert_eq!(auth, "Bearer token-1");
        assert_eq!(body["provider"], "apns");
        assert_eq!(body["apnsTopic"], "dev.botseat.mobile");
        let raw = body.to_string();
        assert!(!raw.contains(SECRET_BODY) && !raw.contains("Research Bot"));
        assert_eq!(body["apnsPayload"]["aps"]["mutable-content"], 1);
        let enc = body["apnsPayload"]["bs"]["enc"].as_str().unwrap();
        assert_eq!(decrypt_enc(enc)["title"], "Research Bot");
    }
    assert_eq!(
        device_state(&pool, ios).await.1.as_deref(),
        Some("delivered")
    );
    assert_eq!(
        device_state(&pool, legacy).await.1.as_deref(),
        Some("skipped")
    );
    let stored = route_value(&pool).await;
    assert_eq!(stored["instanceId"], "inst-1");
    assert!(stored["instanceTokenEnc"].is_string());

    // Relay forgets the instance: 401 -> clear credential, register again, retry once.
    mock.lock()
        .unwrap()
        .push_script
        .push((401, json!({ "error": "invalid_instance" })));
    enqueue_message(&pool, &user).await;
    dispatcher(&pool, &base).drain().await.unwrap();
    {
        let st = mock.lock().unwrap();
        assert_eq!(st.registrations.len(), 2);
        assert_eq!(st.pushes.len(), 3);
        assert_eq!(st.pushes[2].0, "Bearer token-2");
    }
    assert_eq!(route_value(&pool).await["instanceId"], "inst-2");
}

#[tokio::test]
async fn terms_outdated_pauses_relay_and_unifiedpush_gone_disables_device() {
    let pool = isolated_pool().await;
    let (base, mock) = start_mock().await;
    set_route(&pool, json!({ "mode": "relay", "termsAcceptedVersion": 1 })).await;
    let user = seed_user(&pool).await;
    let fcm = seed_device(
        &pool,
        &user,
        "android-fcm-0003",
        "android",
        "fcm",
        "fcm-token-abcdefghijklmnop",
        true,
    )
    .await;
    let up = seed_device(
        &pool,
        &user,
        "android-up-0003",
        "android",
        "unifiedpush",
        &format!("{base}/up/3"),
        true,
    )
    .await;

    {
        let mut st = mock.lock().unwrap();
        st.push_script.push((
            200,
            json!({ "result": "rejected", "reason": "terms_outdated" }),
        ));
        st.up_status = 410;
    }
    enqueue_message(&pool, &user).await;
    dispatcher(&pool, &base).drain().await.unwrap();

    assert_eq!(route_value(&pool).await["termsOutdated"], true);
    assert_eq!(device_state(&pool, fcm).await.1.as_deref(), Some("skipped"));
    let (up_active, up_result) = device_state(&pool, up).await;
    assert!(!up_active);
    assert_eq!(up_result.as_deref(), Some("invalid_token"));
    {
        let st = mock.lock().unwrap();
        let fcm_push = &st.pushes[0].1;
        assert_eq!(fcm_push["provider"], "fcm");
        assert!(fcm_push["fcmData"]["bs_enc"].is_string());
        assert!(!fcm_push.to_string().contains(SECRET_BODY));
    }

    // While terms are outdated the relay is not called at all.
    enqueue_message(&pool, &user).await;
    dispatcher(&pool, &base).drain().await.unwrap();
    assert_eq!(mock.lock().unwrap().pushes.len(), 1);
}

#[tokio::test]
async fn bot_messages_enqueue_push_for_owner_with_active_device() {
    let pool = isolated_pool().await;
    let user = seed_user(&pool).await;
    seed_device(
        &pool,
        &user,
        "android-local-04",
        "android",
        "local_stream",
        "local:android-local-04",
        true,
    )
    .await;
    let bot_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO bots (id, owner_user_id, name, status, onboarding_status, space_type,
                          enterprise_lifecycle, environment_mode)
        VALUES ($1, $2, 'Writer', 'active', 'completed', 'personal', 'active', 'host')
        "#,
    )
    .bind(bot_id)
    .bind(&user)
    .execute(&pool)
    .await
    .unwrap();
    let dm = new_uuid_v7();
    let agent_dm = new_uuid_v7();
    for (id, kind) in [(dm, "bot_dm"), (agent_dm, "agent_dm")] {
        sqlx::query("INSERT INTO channels (id, kind, name) VALUES ($1, $2, 'c')")
            .bind(id)
            .bind(kind)
            .execute(&pool)
            .await
            .unwrap();
    }
    let chat = botseat_db::Spec005ChatRepo::new(pool.clone());
    chat.append_agent_message(dm, Some(bot_id), None, "Draft ready", None, json!({}))
        .await
        .unwrap();
    chat.append_agent_message(agent_dm, Some(bot_id), None, "internal", None, json!({}))
        .await
        .unwrap();

    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT payload FROM outbox_deliveries WHERE topic = 'push.notification'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1, "agent_dm messages must not push");
    assert_eq!(rows[0]["userId"], user);
    assert_eq!(rows[0]["title"], "Writer");
    assert_eq!(rows[0]["body"], "Draft ready");
    assert_eq!(rows[0]["isFinal"], true);

    let report = PushNotificationDispatcher::new(pool.clone(), None, None)
        .with_auth_secret(AUTH_SECRET.to_vec())
        .drain()
        .await
        .unwrap();
    assert_eq!(report.delivered, 1);
}

#[tokio::test]
async fn transient_failure_retries_only_pending_devices() {
    let pool = isolated_pool().await;
    let (base, mock) = start_mock().await;
    set_route(&pool, json!({ "mode": "relay", "termsAcceptedVersion": 1 })).await;
    let user = seed_user(&pool).await;
    let fcm = seed_device(
        &pool,
        &user,
        "android-fcm-0004",
        "android",
        "fcm",
        "fcm-token-retry-abcdefgh",
        true,
    )
    .await;
    seed_device(
        &pool,
        &user,
        "android-local-0004",
        "android",
        "local_stream",
        "local:android-local-0004",
        true,
    )
    .await;
    mock.lock().unwrap().push_script.push((
        200,
        json!({ "result": "retry", "reason": "rate_limited", "retryAfterSeconds": 1 }),
    ));
    let outbox = enqueue_message(&pool, &user).await;
    dispatcher(&pool, &base).drain().await.unwrap();

    let payload: Value = sqlx::query_scalar("SELECT payload FROM outbox_deliveries WHERE id = $1")
        .bind(outbox)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(payload["retryDeviceIds"], json!([fcm.to_string()]));

    sqlx::query("UPDATE outbox_deliveries SET available_at = now() WHERE id = $1")
        .bind(outbox)
        .execute(&pool)
        .await
        .unwrap();
    dispatcher(&pool, &base).drain().await.unwrap();

    let local_events: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE topic = 'notification.deliver'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        local_events, 1,
        "local_stream device must not be notified twice"
    );
    assert_eq!(mock.lock().unwrap().pushes.len(), 2);
    assert_eq!(
        device_state(&pool, fcm).await.1.as_deref(),
        Some("delivered")
    );
}
