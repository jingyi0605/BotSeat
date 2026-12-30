//! Spec 014.1 PG17 integration tests for push route endpoints:
//! - device registration with payload keys and the new `unifiedpush` / `local_stream` channels
//! - `GET/PUT /api/notification-route` (local-only default, relay registration, opt-out deletes
//!   the credential), official terms proxy and test push
//! - enterprise instances: personal route changes are refused, Hub internal route applies
//! - `notification.deliver` events are hidden from other users on `/api/events/poll`

mod common;

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::models::{NewEvent, User};
use botseat_db::{EventLogRepo, IdentityRepo, hash_password_argon2id};
use chrono::{Duration, Utc};
use common::{ENTERPRISE_CAPS_HEADER, TestApp, response_json};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;

async fn seed_user_and_token(app: &TestApp, user_id: &str) -> String {
    let id_repo = IdentityRepo::new(app.pool.clone());
    let now = Utc::now();
    id_repo
        .upsert_user(&User {
            id: user_id.to_owned(),
            username: Some(user_id.to_owned()),
            display_name: Some(user_id.to_owned()),
            email: None,
            account_source: "local".to_owned(),
            password_hash: Some(hash_password_argon2id("TestPass123!").unwrap()),
            password_algo: botseat_core::enums::PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let raw_token = format!("tok-{}-{}", user_id, Uuid::new_v4().simple());
    id_repo
        .upsert_session(&botseat_core::models::Session {
            id: format!("sess-{}", Uuid::new_v4().simple()),
            user_id: user_id.to_owned(),
            token_hash: botseat_core::sha256_hex(raw_token.as_bytes()),
            source: botseat_core::enums::SessionSource::Local,
            refreshed_at: Some(now),
            expires_at: now + Duration::hours(24),
            revoked_at: None,
            created_at: now,
        })
        .await
        .unwrap();
    raw_token
}

async fn call(
    app: &TestApp,
    method: Method,
    uri: &str,
    bearer: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header("x-botseat-client-capabilities", ENTERPRISE_CAPS_HEADER);
    let req = match body {
        Some(b) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&b).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.send(req).await;
    let status = resp.status();
    (status, response_json(resp).await)
}

/// Minimal relay mock recording registrations.
async fn start_relay() -> (String, Arc<Mutex<Vec<Value>>>) {
    let regs: Arc<Mutex<Vec<Value>>> = Arc::default();
    let regs_c = regs.clone();
    let app = Router::new()
        .route(
            "/v1/terms",
            get(|| async {
                Json(json!({
                    "version": 1,
                    "minVersion": 1,
                    "summary": { "zh-CN": "摘要", "en-US": "Summary" },
                    "termsUrl": "https://push.botseat.cc/terms",
                    "privacyUrl": "https://push.botseat.cc/privacy"
                }))
            }),
        )
        .route(
            "/v1/instances",
            post(move |Json(body): Json<Value>| {
                let regs = regs_c.clone();
                async move {
                    regs.lock().unwrap().push(body);
                    (
                        StatusCode::CREATED,
                        Json(json!({ "instanceId": "inst-1", "instanceToken": "token-1" })),
                    )
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), regs)
}

fn device_body(installation_id: &str, provider: &str, token: &str) -> Value {
    let platform = if provider == "apns" { "ios" } else { "android" };
    let mut body = json!({
        "installationId": installation_id,
        "platform": platform,
        "pushToken": token,
        "provider": provider,
        "notificationScope": "d".repeat(64),
        "payloadKey": STANDARD.encode([9u8; 32]),
        "payloadKeyVersion": 1,
    });
    if provider == "apns" {
        body["apnsEnvironment"] = json!("production");
        body["apnsTopic"] = json!("dev.botseat.mobile");
    }
    body
}

#[tokio::test]
async fn personal_route_registration_opt_in_opt_out_and_test_push() {
    let app = TestApp::new_personal().await;
    let token = seed_user_and_token(&app, "owner-1").await;
    let (relay, regs) = start_relay().await;

    // Default route: local only, owner can manage.
    let (st, route) = call(&app, Method::GET, "/api/notification-route", &token, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(route["mode"], "local_only");
    assert_eq!(route["official"], true);
    assert_eq!(route["canManage"], true);
    assert_eq!(route["managedByEnterprise"], false);

    // Registration: iOS with payload key, local_stream with server-generated token.
    let (st, ios) = call(
        &app,
        Method::POST,
        "/api/notification-devices",
        &token,
        Some(device_body("ios-install-0001", "apns", &"e".repeat(64))),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{ios}");
    assert_eq!(ios["provider"], "apns");
    assert_eq!(ios["payloadKeyRegistered"], true);
    assert_eq!(ios["route"]["device"]["localOnlyRoute"], true);

    let (st, local) = call(
        &app,
        Method::POST,
        "/api/notification-devices",
        &token,
        Some(device_body("android-local-0001", "local_stream", "")),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{local}");
    let stored: String = sqlx::query_scalar(
        "SELECT token FROM push_devices WHERE installation_id = 'android-local-0001'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(stored, "local:android-local-0001");

    // Invalid registrations.
    let mut bad_key = device_body("android-up-0001", "unifiedpush", "https://ntfy.example/up1");
    bad_key["payloadKey"] = json!(STANDARD.encode([1u8; 16]));
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/notification-devices",
        &token,
        Some(bad_key),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/notification-devices",
        &token,
        Some(device_body(
            "android-up-0002",
            "unifiedpush",
            "http://ntfy.example/plain-http",
        )),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call(
        &app,
        Method::POST,
        "/api/notification-devices",
        &token,
        Some(device_body("ios-install-0002", "fcm", &"f".repeat(40))),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "android+fcm stays valid");

    // Test push: refused for APNs under local-only, accepted for local_stream.
    let (st, err) = call(
        &app,
        Method::POST,
        "/api/notification-devices/ios-install-0001/test",
        &token,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(err["error"]["code"], "route_local_only");
    let (st, ok) = call(
        &app,
        Method::POST,
        "/api/notification-devices/android-local-0001/test",
        &token,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    assert!(ok["outboxId"].is_string());

    // Custom relay (no official terms consent needed) registers immediately.
    let (st, route) = call(
        &app,
        Method::PUT,
        "/api/notification-route",
        &token,
        Some(json!({ "mode": "relay", "relayUrl": relay })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{route}");
    assert_eq!(route["mode"], "relay");
    assert_eq!(route["official"], false);
    assert_eq!(route["relayRegistered"], true);
    assert_eq!(regs.lock().unwrap().len(), 1);
    let stored: Value =
        sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = 'push_route'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(stored["termsAcceptedBy"], "owner-1");
    assert!(stored["instanceTokenEnc"].is_string());
    assert!(
        !stored.to_string().contains("token-1"),
        "credential must be encrypted"
    );

    // Opting out deletes the credential.
    let (st, route) = call(
        &app,
        Method::PUT,
        "/api/notification-route",
        &token,
        Some(json!({ "mode": "local_only" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(route["mode"], "local_only");
    assert_eq!(route["relayRegistered"], false);
    let stored: Value =
        sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = 'push_route'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert!(stored.get("instanceTokenEnc").is_none());
}

#[tokio::test]
async fn notification_deliver_events_are_private_to_their_user() {
    let app = TestApp::new_personal().await;
    let token_a = seed_user_and_token(&app, "user-a").await;
    let token_b = seed_user_and_token(&app, "user-b").await;
    EventLogRepo::new(app.pool.clone())
        .append(&NewEvent {
            topic: botseat_core::event_topics::NOTIFICATION_DELIVER.to_owned(),
            entity_id: Some("user-a".to_owned()),
            payload: json!({ "installationId": "dev-a", "notification": { "body": "secret" } }),
        })
        .await
        .unwrap();

    let (st, a) = call(
        &app,
        Method::GET,
        "/api/events/poll?after=0&waitMs=0",
        &token_a,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(a.to_string().contains("notification.deliver"));
    let (_, b) = call(
        &app,
        Method::GET,
        "/api/events/poll?after=0&waitMs=0",
        &token_b,
        None,
    )
    .await;
    assert!(!b.to_string().contains("notification.deliver"));
}

#[tokio::test]
async fn enterprise_route_is_managed_by_hub() {
    let app = TestApp::new_enterprise("ent-1", None).await;
    let (relay, regs) = start_relay().await;
    let control = app
        .state
        .config
        .control_token
        .clone()
        .expect("control token");

    let (st, view) = call(
        &app,
        Method::GET,
        "/api/internal/enterprise/notification-route",
        &control,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{view}");
    assert_eq!(view["mode"], "local_only");
    assert_eq!(view["managedByEnterprise"], true);
    assert_eq!(view["enterpriseRouteConfigured"], false);
    assert_eq!(view["canManage"], false);

    let (st, view) = call(
        &app,
        Method::PUT,
        "/api/internal/enterprise/notification-route",
        &control,
        Some(json!({ "mode": "relay", "relayUrl": relay })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{view}");
    assert_eq!(view["mode"], "relay");
    assert_eq!(view["enterpriseRouteConfigured"], true);
    assert_eq!(regs.lock().unwrap().len(), 1);
    let stored: Value =
        sqlx::query_scalar("SELECT value FROM system_settings WHERE namespace = 'push_route'")
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(stored["managedBy"], "enterprise");
    assert_eq!(stored["termsAcceptedBy"], "enterprise-admin");

    let (st, _) = call(
        &app,
        Method::DELETE,
        "/api/internal/enterprise/notification-route",
        &control,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn personal_instance_rejects_enterprise_internal_route() {
    let app = TestApp::new_personal().await;
    let control = app
        .state
        .config
        .control_token
        .clone()
        .expect("control token");
    let (st, err) = call(
        &app,
        Method::PUT,
        "/api/internal/enterprise/notification-route",
        &control,
        Some(json!({ "mode": "local_only" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(err["error"]["code"], "enterprise_only");
}

#[tokio::test]
async fn official_relay_requires_current_terms_version() {
    let (relay, regs) = start_relay().await;
    let tmp = tempfile::TempDir::new().unwrap();
    let mut cfg = botseat_server::ServerConfig::for_tests(tmp.path().to_path_buf());
    // Staging override replaces the official relay; consent is still required.
    cfg.push_relay_url_override = Some(relay.clone());
    let app = TestApp::with_config(cfg, tmp).await;
    let token = seed_user_and_token(&app, "owner-2").await;

    let (st, terms) = call(
        &app,
        Method::GET,
        "/api/notification-route/official-terms",
        &token,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(terms["version"], 1);

    // Missing and wrong versions are refused with the terms attached.
    for body in [
        json!({ "mode": "relay" }),
        json!({ "mode": "relay", "acceptedTermsVersion": 0 }),
        json!({ "mode": "relay", "relayUrl": "https://push.botseat.cc/" }),
    ] {
        let (st, err) = call(
            &app,
            Method::PUT,
            "/api/notification-route",
            &token,
            Some(body),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "{err}");
        assert_eq!(err["error"]["code"], "terms_acceptance_required");
    }
    assert!(regs.lock().unwrap().is_empty());

    // Current version: the explicit official URL is normalised so the override applies.
    let (st, route) = call(
        &app,
        Method::PUT,
        "/api/notification-route",
        &token,
        Some(json!({
            "mode": "relay",
            "relayUrl": "https://push.botseat.cc",
            "acceptedTermsVersion": 1
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{route}");
    assert_eq!(route["official"], true);
    assert_eq!(route["relayUrl"], relay);
    assert_eq!(route["termsAcceptedVersion"], 1);
    assert_eq!(route["relayRegistered"], true);
    assert_eq!(regs.lock().unwrap()[0]["acceptedTermsVersion"], 1);
}

#[tokio::test]
async fn enterprise_instance_refuses_personal_route_changes() {
    let app = TestApp::new_enterprise("ent-2", None).await;
    let token = seed_user_and_token(&app, "member-1").await;
    let (st, err) = call(
        &app,
        Method::PUT,
        "/api/notification-route",
        &token,
        Some(json!({ "mode": "relay", "relayUrl": "https://relay.example.com" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err}");
    assert_eq!(err["error"]["code"], "route_managed_by_enterprise");
}

#[tokio::test]
async fn notification_stream_only_sends_own_device_and_replays_from_cursor() {
    use futures_util::StreamExt;
    use std::time::Duration as StdDuration;

    let app = TestApp::new_personal().await;
    let token = seed_user_and_token(&app, "user-s").await;
    let repo = EventLogRepo::new(app.pool.clone());
    let deliver = |user: &str, device: &str, body: &str| NewEvent {
        topic: botseat_core::event_topics::NOTIFICATION_DELIVER.to_owned(),
        entity_id: Some(user.to_owned()),
        payload: json!({ "installationId": device, "notification": { "body": body } }),
    };
    let head = repo
        .append(&deliver("user-s", "dev-s", "before-cursor"))
        .await
        .unwrap()
        .sequence;
    // Written while the device was "offline": only the first one belongs to it.
    repo.append(&deliver("user-s", "dev-s", "mine-1"))
        .await
        .unwrap();
    repo.append(&deliver("user-s", "dev-other", "other-device"))
        .await
        .unwrap();
    repo.append(&deliver("user-x", "dev-s", "other-user"))
        .await
        .unwrap();
    repo.append(&NewEvent {
        topic: botseat_core::event_topics::NOTIFICATION_DELIVER.to_owned(),
        entity_id: Some("user-s".to_owned()),
        payload: json!({ "notification": { "body": "no-device" } }),
    })
    .await
    .unwrap();

    let resp = app
        .send(
            Request::builder()
                .uri(format!(
                    "/api/notification-stream?installationId=dev-s&cursor={head}"
                ))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let mut stream = resp.into_body().into_data_stream();
    let mut seen = String::new();
    while let Ok(Some(Ok(chunk))) =
        tokio::time::timeout(StdDuration::from_millis(800), stream.next()).await
    {
        seen.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(seen.contains("mine-1"), "{seen}");
    for leaked in ["before-cursor", "other-device", "other-user", "no-device"] {
        assert!(!seen.contains(leaked), "{leaked} leaked: {seen}");
    }
}
