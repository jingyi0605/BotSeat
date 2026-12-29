//! Real PG17 E2E test for disbanding a group chat (`DELETE /api/v0/channels/:id`):
//! 1. Removes the group, its messages, routines and dependent rows without FK violations
//!    (including `voice_sessions` that reference the channel without ON DELETE CASCADE);
//! 2. Emits `channel.deleted` and drops the group from `client-bootstrap`;
//! 3. Keeps member bots and their direct chats untouched;
//! 4. Refuses to delete a bot's direct channel through this endpoint.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use common::{TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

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

fn empty_req(method: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}

async fn create_bot(app: &TestApp, name: &str) -> (Uuid, Uuid) {
    let resp = app
        .send(json_req("POST", "/api/v0/bots", json!({ "name": name })))
        .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let body = response_json(resp).await;
    (
        Uuid::parse_str(body["bot"]["id"].as_str().unwrap()).unwrap(),
        Uuid::parse_str(body["dmChannelId"].as_str().unwrap()).unwrap(),
    )
}

async fn count(app: &TestApp, sql: &str, id: Uuid) -> i64 {
    sqlx::query_scalar::<_, i64>(sql)
        .bind(id)
        .fetch_one(&app.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn disband_group_removes_group_and_keeps_member_bots() {
    let app = personal_app_no_auth().await;
    let (bot_a, dm_a) = create_bot(&app, "Alpha").await;
    let (bot_b, _dm_b) = create_bot(&app, "Beta").await;

    let create_grp = app
        .send(json_req(
            "POST",
            "/api/v0/channels",
            json!({ "kind": "group", "name": "Ops Squad", "memberBotIds": [bot_a, bot_b] }),
        ))
        .await;
    assert_eq!(create_grp.status(), StatusCode::CREATED);
    let grp_id = Uuid::parse_str(
        response_json(create_grp).await["channel"]["id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();

    // Seed history, a group routine and a voice session bound to the group.
    let msg = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{grp_id}/messages"),
            json!({ "content": "Kick off the sprint", "clientId": "disband-m1" }),
        ))
        .await;
    assert_eq!(msg.status(), StatusCode::ACCEPTED);
    let routine = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{grp_id}/routines"),
            json!({
                "name": "Daily sync",
                "prompt": "Summarize progress",
                "scheduleKind": "interval",
                "intervalSeconds": 3600,
            }),
        ))
        .await;
    assert_eq!(routine.status(), StatusCode::CREATED);
    sqlx::query(
        "INSERT INTO voice_sessions (id, owner_user_id, channel_id, mode, provider_id, status)
         SELECT $1, metadata->>'ownerUserId', id, 'group', 'test', 'ended' FROM channels WHERE id = $2",
    )
    .bind(new_uuid_v7())
    .bind(grp_id)
    .execute(&app.pool)
    .await
    .unwrap();

    // A bot's direct channel cannot be disbanded.
    let dm_del = app
        .send(empty_req("DELETE", &format!("/api/v0/channels/{dm_a}")))
        .await;
    assert_eq!(dm_del.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        count(&app, "SELECT COUNT(*) FROM channels WHERE id = $1", dm_a).await,
        1
    );

    let del = app
        .send(empty_req("DELETE", &format!("/api/v0/channels/{grp_id}")))
        .await;
    assert_eq!(del.status(), StatusCode::OK);
    assert_eq!(response_json(del).await["ok"], json!(true));

    assert_eq!(
        count(&app, "SELECT COUNT(*) FROM channels WHERE id = $1", grp_id).await,
        0
    );
    assert_eq!(
        count(
            &app,
            "SELECT COUNT(*) FROM channel_messages WHERE channel_id = $1",
            grp_id
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &app,
            "SELECT COUNT(*) FROM routines WHERE channel_id = $1",
            grp_id
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &app,
            "SELECT COUNT(*) FROM voice_sessions WHERE channel_id = $1",
            grp_id
        )
        .await,
        0
    );
    let deleted_events: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE topic = $1 AND entity_id = $2")
            .bind(event_topics::CHANNEL_DELETED)
            .bind(grp_id.to_string())
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(deleted_events, 1);

    // Member bots and their direct chats survive; the group is gone from bootstrap.
    let boot = response_json(app.send(empty_req("GET", "/api/v0/client-bootstrap")).await).await;
    let channel_ids: Vec<&str> = boot["channels"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["id"].as_str())
        .collect();
    assert!(!channel_ids.contains(&grp_id.to_string().as_str()));
    assert!(channel_ids.contains(&dm_a.to_string().as_str()));
    let bot_ids: Vec<&str> = boot["bots"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["id"].as_str())
        .collect();
    assert!(bot_ids.contains(&bot_a.to_string().as_str()));
    assert!(bot_ids.contains(&bot_b.to_string().as_str()));

    // Disbanding twice reports not found.
    let again = app
        .send(empty_req("DELETE", &format!("/api/v0/channels/{grp_id}")))
        .await;
    assert_eq!(again.status(), StatusCode::NOT_FOUND);
}
