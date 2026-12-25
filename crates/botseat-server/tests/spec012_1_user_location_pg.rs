//! Spec 012.1 Req 8: `GetUserLocation` built-in internal tool PG17 integration tests.
//!
//! Verifies:
//! 1. When `BOTSEAT_LOCATION_ENABLED` is false, `GetUserLocation` returns `available: false` (never 404).
//! 2. When location sharing is enabled and a fix is uploaded via `PUT /api/v0/location`,
//!    `GetUserLocation` returns coordinates, accuracy, capturedAt, ageMinutes, and device.
//! 3. Subagent invocations of `GetUserLocation` are refused (`ok: false`).
//! 4. Clearing location via `DELETE /api/v0/location` returns `available: false` again.

mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use botseat_core::enums::PasswordAlgo;
use botseat_core::models::User;
use botseat_db::IdentityRepo;
use botseat_server::config::ServerConfig;
use chrono::Utc;
use common::{TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

async fn setup_user_and_bot(app: &TestApp, user_id: &str, username: &str) -> (String, Uuid) {
    let now = Utc::now();
    IdentityRepo::new(app.pool.clone())
        .upsert_user(&User {
            id: user_id.to_owned(),
            username: Some(username.to_owned()),
            display_name: Some("Location Tester".to_owned()),
            email: Some(format!("{username}@example.com")),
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
                    serde_json::to_vec(
                        &json!({ "username": username, "password": "StrongPassword123!" }),
                    )
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(login_res.status(), StatusCode::OK, "login failed");
    let cookie = login_res
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let bot_res = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/bots")
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "name": "LocBot", "isPrimary": true }).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(bot_res.status(), StatusCode::CREATED);
    let bot_body = response_json(bot_res).await;
    let bot_id = Uuid::parse_str(bot_body["bot"]["id"].as_str().unwrap()).unwrap();
    (cookie, bot_id)
}

async fn call_get_user_location(
    app: &TestApp,
    bot_id: Uuid,
    is_subagent: bool,
) -> (StatusCode, Value) {
    let res = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/tools/call")
                .header(
                    header::AUTHORIZATION,
                    format!(
                        "Bearer {}",
                        app.state.config.control_token.as_deref().unwrap_or("")
                    ),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "botId": bot_id,
                        "toolName": "GetUserLocation",
                        "arguments": {},
                        "isSubagent": is_subagent,
                        "subagentType": if is_subagent { Some("executor") } else { None::<&str> },
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    let status = res.status();
    let body = response_json(res).await;
    (status, body)
}

#[tokio::test]
async fn get_user_location_returns_unavailable_when_feature_disabled() {
    let tmp = TempDir::new().expect("create temp dir");
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.location_enabled = false;
    let app = TestApp::with_config(cfg, tmp).await;
    let (_cookie, bot_id) = setup_user_and_bot(&app, "loc-user-disabled", "locdisabled").await;

    let (status, body) = call_get_user_location(&app, bot_id, false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["available"], json!(false));
    assert!(
        body["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("disabled")
    );
}

#[tokio::test]
async fn get_user_location_full_lifecycle_and_subagent_refusal() {
    let tmp = TempDir::new().expect("create temp dir");
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.location_enabled = true;
    let app = TestApp::with_config(cfg, tmp).await;
    let (cookie, bot_id) = setup_user_and_bot(&app, "loc-user-enabled", "locenabled").await;

    // 1. Before sharing enabled -> available: false
    let (status, body) = call_get_user_location(&app, bot_id, false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["available"], json!(false));

    // 2. Read initial state & enable sharing
    let get_res = app
        .send(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v0/location")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get_res.status(), StatusCode::OK);
    let init_state = response_json(get_res).await;
    let rev1 = init_state["sharing"]["revision"]
        .as_str()
        .unwrap()
        .to_owned();

    let enable_res = app
        .send(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v0/location/sharing")
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "enabled": true, "expectedRevision": rev1 }).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(enable_res.status(), StatusCode::OK);
    let enabled_state = response_json(enable_res).await;
    let rev2 = enabled_state["sharing"]["revision"]
        .as_str()
        .unwrap()
        .to_owned();

    // 3. Upload a fix via PUT /api/v0/location
    let captured_at = Utc::now().to_rfc3339();
    let put_res = app
        .send(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v0/location")
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "sharingRevision": rev2,
                        "fix": {
                            "latitude": 31.2304,
                            "longitude": 121.4737,
                            "accuracyMeters": 35.4,
                            "capturedAt": captured_at,
                            "device": "computer"
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(put_res.status(), StatusCode::OK);

    // 4. Parent bot calls GetUserLocation -> available: true with fix
    let (status, body) = call_get_user_location(&app, bot_id, false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], json!(true));
    assert_eq!(body["available"], json!(true));
    assert_eq!(body["latitude"], json!(31.2304));
    assert_eq!(body["longitude"], json!(121.4737));
    assert_eq!(body["accuracyMeters"], json!(35));
    assert_eq!(body["device"], json!("computer"));
    assert!(body["ageMinutes"].as_i64().unwrap() >= 0);

    // 5. Subagent calling GetUserLocation -> refused
    let (sub_status, sub_body) = call_get_user_location(&app, bot_id, true).await;
    assert_eq!(sub_status, StatusCode::OK);
    assert_eq!(sub_body["ok"], json!(false));
    assert!(
        sub_body["result"]
            .as_str()
            .unwrap_or_default()
            .contains("forbidden")
    );

    // 6. Clear location -> available: false
    let del_res = app
        .send(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/v0/location")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(del_res.status(), StatusCode::OK);

    let (after_status, after_body) = call_get_user_location(&app, bot_id, false).await;
    assert_eq!(after_status, StatusCode::OK);
    assert_eq!(after_body["ok"], json!(true));
    assert_eq!(after_body["available"], json!(false));
}
