//! Real PG17 tests for the chat transcript data feeding the structured timeline UI:
//! - `GET /api/v0/channels/:id/activity` exposes active runs with their in-flight tool item
//! - A2A `SendToAgent` exchanges are projected into both bots' `bot_dm` history with
//!   `toAgent` / `fromAgent` metadata and notify both DM timelines via events.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use common::{TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

async fn personal_app() -> TestApp {
    let tmp = TempDir::new().unwrap();
    let mut cfg = botseat_server::ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.space_env.auth_mode = AuthMode::Disabled;
    TestApp::with_config(cfg, tmp).await
}

fn json_req(method: &str, uri: &str, body: Option<Value>) -> Request<Body> {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    match body {
        Some(b) => builder.body(Body::from(b.to_string())).unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

fn internal_tool_req(body: Value) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/internal/tools/call")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn create_bot(app: &TestApp, name: &str) -> Uuid {
    let r = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            Some(json!({ "name": name })),
        ))
        .await,
    )
    .await;
    Uuid::parse_str(r["bot"]["id"].as_str().unwrap()).unwrap()
}

async fn bot_dm_channel(app: &TestApp, bot_id: Uuid) -> Uuid {
    sqlx::query_scalar(
        "SELECT c.id FROM channels c JOIN channel_members cm ON cm.channel_id = c.id \
         WHERE c.kind = 'bot_dm' AND cm.bot_id = $1",
    )
    .bind(bot_id)
    .fetch_one(&app.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn channel_activity_reports_running_tool_item() {
    let app = personal_app().await;
    let bot = create_bot(&app, "雪兔").await;
    let dm = bot_dm_channel(&app, bot).await;

    // No active run yet.
    let empty = response_json(
        app.send(json_req(
            "GET",
            &format!("/api/v0/channels/{dm}/activity"),
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(empty["runs"], json!([]));

    let run_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, origin, status, started_at) \
         VALUES ($1, $2, $3, 'chat', 'running', now())",
    )
    .bind(run_id)
    .bind(bot)
    .bind(dm)
    .execute(&app.pool)
    .await
    .unwrap();

    // Running without items -> "thinking" (activity null, not committed).
    let thinking = response_json(
        app.send(json_req(
            "GET",
            &format!("/api/v0/channels/{dm}/activity"),
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(thinking["runs"][0]["botId"], json!(bot));
    assert_eq!(thinking["runs"][0]["activity"], Value::Null);
    assert_eq!(thinking["runs"][0]["committed"], json!(false));

    // A running WebSearch tool item becomes the live caption source.
    let item_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO run_items (id, run_id, sequence, kind, status, payload) \
         VALUES ($1, $2, 1, 'tool', 'running', $3)",
    )
    .bind(item_id)
    .bind(run_id)
    .bind(json!({ "callId": "c1", "toolName": "WebSearch" }))
    .execute(&app.pool)
    .await
    .unwrap();
    let searching = response_json(
        app.send(json_req(
            "GET",
            &format!("/api/v0/channels/{dm}/activity"),
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(
        searching["runs"][0]["activity"]["toolName"],
        json!("WebSearch")
    );
    assert_eq!(searching["runs"][0]["activity"]["status"], json!("running"));
    assert_eq!(searching["runs"][0]["committed"], json!(true));

    // Settling the item (worker update path) clears the caption; finishing the run clears the row.
    botseat_db::RuntimeRepo::new(app.pool.clone())
        .update_run_item(item_id, "completed", &json!({ "toolName": "WebSearch" }))
        .await
        .unwrap();
    let settled = response_json(
        app.send(json_req(
            "GET",
            &format!("/api/v0/channels/{dm}/activity"),
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(settled["runs"][0]["activity"], Value::Null);

    sqlx::query("UPDATE runs SET status = 'completed' WHERE id = $1")
        .bind(run_id)
        .execute(&app.pool)
        .await
        .unwrap();
    let done = response_json(
        app.send(json_req(
            "GET",
            &format!("/api/v0/channels/{dm}/activity"),
            None,
        ))
        .await,
    )
    .await;
    assert_eq!(done["runs"], json!([]));
}

#[tokio::test]
async fn a2a_exchange_is_projected_into_both_bot_dms() {
    let app = personal_app().await;
    let atlas = create_bot(&app, "Atlas").await;
    let ledger = create_bot(&app, "Ledger").await;
    let atlas_dm = bot_dm_channel(&app, atlas).await;
    let ledger_dm = bot_dm_channel(&app, ledger).await;

    // A normal DM message first, so the projection interleaves by time.
    let sent = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{atlas_dm}/messages"),
            Some(json!({ "content": "请和 Ledger 核对发票" })),
        ))
        .await;
    assert!(sent.status().is_success(), "{}", sent.status());

    for (from, to, content) in [
        (atlas, ledger, "Ledger，请核对 12 月发票"),
        (ledger, atlas, "已核对，¥2,200 下周到票"),
    ] {
        let r = app
            .send(internal_tool_req(json!({
                "toolName": "SendToAgent",
                "botId": from,
                "arguments": { "toBotId": to, "content": content }
            })))
            .await;
        assert_eq!(r.status(), StatusCode::OK);
    }

    let history = response_json(
        app.send(json_req(
            "GET",
            &format!("/api/v0/channels/{atlas_dm}/history"),
            None,
        ))
        .await,
    )
    .await;
    let msgs = history["messages"].as_array().unwrap();
    let a2a: Vec<&Value> = msgs
        .iter()
        .filter(|m| m["conversation_source"] == json!("a2a"))
        .collect();
    assert_eq!(a2a.len(), 2, "both A2A messages projected: {msgs:#?}");
    assert_eq!(a2a[0]["metadata"]["toAgent"]["id"], json!(ledger));
    assert_eq!(a2a[0]["metadata"]["toAgent"]["name"], json!("Ledger"));
    assert_eq!(a2a[1]["metadata"]["fromAgent"]["id"], json!(ledger));
    assert_eq!(a2a[1]["sender_bot_id"], json!(ledger));
    assert_eq!(a2a[1]["channel_id"], json!(atlas_dm));
    // The ordinary user message comes first (time ordered merge).
    assert_eq!(msgs[0]["sender_kind"], json!("user"));

    // Ledger's DM sees the mirror directions.
    let ledger_history = response_json(
        app.send(json_req(
            "GET",
            &format!("/api/v0/channels/{ledger_dm}/history"),
            None,
        ))
        .await,
    )
    .await;
    let ledger_a2a: Vec<&Value> = ledger_history["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["conversation_source"] == json!("a2a"))
        .collect();
    assert_eq!(ledger_a2a.len(), 2);
    assert_eq!(ledger_a2a[0]["metadata"]["fromAgent"]["id"], json!(atlas));
    assert_eq!(ledger_a2a[1]["metadata"]["toAgent"]["id"], json!(atlas));

    // Both DM timelines received a `channel.message.created` event flagged as A2A.
    for dm in [atlas_dm, ledger_dm] {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM events WHERE topic = 'channel.message.created' \
             AND entity_id = $1 AND (payload->>'a2a')::boolean IS TRUE",
        )
        .bind(dm.to_string())
        .fetch_one(&app.pool)
        .await
        .unwrap();
        assert_eq!(count, 2, "A2A events for {dm}");
    }
}
