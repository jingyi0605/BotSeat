//! Two clients share the same read state across event delivery and reloads.
mod common;

use axum::body::Body;
use axum::http::{Request, header};
use botseat_core::AuthMode;
use botseat_db::Spec005ChatRepo;
use common::{TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

async fn request(app: &TestApp, method: &str, path: &str, data: Value) -> Value {
    let resp = app
        .send(
            Request::builder()
                .method(method)
                .uri(format!("/api/v0/{path}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(data.to_string()))
                .unwrap(),
        )
        .await;
    let status = resp.status();
    let body = response_json(resp).await;
    assert!(status.is_success(), "{path}: {status} {body}");
    body
}

#[tokio::test]
async fn read_receipts_survive_reload_without_swallowing_a_concurrent_reply() {
    let tmp = TempDir::new().unwrap();
    let mut cfg = botseat_server::ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    let app = TestApp::with_config(cfg, tmp).await;
    let created = request(&app, "POST", "bots", json!({"name": "Unread"})).await;
    let dm = created["dmChannelId"].as_str().unwrap();
    let channel_id = Uuid::parse_str(dm).unwrap();
    let bot = Uuid::parse_str(created["bot"]["id"].as_str().unwrap()).unwrap();
    let repo = Spec005ChatRepo::new(app.pool.clone());
    let read = format!("channels/{dm}/read");
    let mute = format!("channels/{dm}/notification-mute");
    let compact = "notification-state?unreadOnly=true";
    let reply = || repo.append_agent_message(channel_id, Some(bot), None, "Reply", None, json!({}));
    for _ in 0..101 {
        reply().await.unwrap();
    }
    let web = request(&app, "GET", "notification-state", Value::Null).await;
    assert_eq!(web["outcomeNotifications"].as_array().unwrap().len(), 100);
    assert_eq!(web["badgeCount"], 101);
    let receipt = &web["unreadByChannel"][dm];
    assert_eq!(receipt["count"], 101);
    let history = request(
        &app,
        "GET",
        &format!("channels/{dm}/history?limit=200"),
        Value::Null,
    )
    .await;
    assert_eq!(
        history["messages"][100]["sequence"].to_string(),
        receipt["throughSequence"]
    );
    let (late, _) = reply().await.unwrap();
    let partial = request(&app, "POST", &read, receipt.clone()).await;
    assert_eq!(partial["unreadCount"], 1);
    let desktop = request(&app, "GET", compact, Value::Null).await;
    assert!(desktop.get("outcomeNotifications").is_none());
    assert_eq!(desktop["unreadByChannel"][dm]["count"], 1);
    assert_eq!(
        desktop["unreadByChannel"][dm]["throughSequence"],
        late.sequence.to_string()
    );
    let cursor = desktop["cursor"].as_str().unwrap();
    request(&app, "POST", &read, desktop["unreadByChannel"][dm].clone()).await;
    let events = request(
        &app,
        "GET",
        &format!("events/poll?after={cursor}&waitMs=0"),
        Value::Null,
    )
    .await;
    assert!(
        events["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["topic"] == "channel.read"
                && e["payload"]["channelId"] == dm
                && e["payload"]["unreadCount"] == 0)
    );
    // An older client may acknowledge the same page after the newer one.
    request(&app, "POST", &read, receipt.clone()).await;
    assert_eq!(
        request(&app, "GET", compact, Value::Null).await["unreadByChannel"],
        json!({})
    );
    reply().await.unwrap();
    for muted in [true, false] {
        request(&app, "PATCH", &mute, json!({"muted": muted})).await;
        assert_eq!(
            request(&app, "GET", compact, Value::Null).await["unreadByChannel"],
            json!({})
        );
    }
    reply().await.unwrap();
    assert_eq!(
        request(&app, "GET", compact, Value::Null).await["unreadByChannel"][dm]["count"],
        1
    );
    assert_eq!(
        request(&app, "POST", &read, json!({})).await["unreadCount"],
        0
    );
}
