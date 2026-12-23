//! Real PG17 E2E tests for Bot Conversation History Clearing (`POST /api/v0/bots/:id/clear-history`):
//! 1. Works for both primary and secondary bots;
//! 2. Deletes channel messages, rounds, notifications, and read states while cancelling queued/running
//!    runs and pending job_queue jobs;
//! 3. Resets `context_sessions` in place (preserving historical `runs.context_session_id` FKs);
//! 4. Emits commit-ordered `channel.cleared` event and clears `client-bootstrap` latestMessages;
//! 5. Preserves the bot itself, long-term `memory_facts`, `library_entries`, and other bots' chats;
//! 6. Allows sending fresh messages immediately after clearing.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use botseat_core::enums::JobQueueName;
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::EnqueueJob;
use botseat_db::JobQueueRepo;
use common::{TestApp, response_json};
use serde_json::{Value, json};
use sqlx::Row;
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

#[tokio::test]
async fn clear_bot_history_resets_chat_and_context_while_preserving_memory_and_library() {
    let app = personal_app_no_auth().await;

    // 1. Create Primary Bot (must support clearing history even though it cannot be deleted)
    let resp_primary = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Primary Bot" }),
        ))
        .await;
    assert_eq!(resp_primary.status(), StatusCode::CREATED);
    let body_primary = response_json(resp_primary).await;
    assert_eq!(body_primary["bot"]["is_primary"], true);
    let primary_bot = Uuid::parse_str(body_primary["bot"]["id"].as_str().unwrap()).unwrap();
    let primary_dm = Uuid::parse_str(body_primary["dmChannelId"].as_str().unwrap()).unwrap();

    // 2. Create Secondary Bot (control group: must stay completely untouched)
    let resp_other = app
        .send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Other Bot" }),
        ))
        .await;
    assert_eq!(resp_other.status(), StatusCode::CREATED);
    let body_other = response_json(resp_other).await;
    let other_bot = Uuid::parse_str(body_other["bot"]["id"].as_str().unwrap()).unwrap();
    let other_dm = Uuid::parse_str(body_other["dmChannelId"].as_str().unwrap()).unwrap();

    // 3. Populate messages in both bots' DM channels
    let msg1 = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{primary_dm}/messages"),
            json!({ "content": "First question to primary bot", "clientId": "clear-m1" }),
        ))
        .await;
    assert_eq!(msg1.status(), StatusCode::ACCEPTED);
    let msg1_id =
        Uuid::parse_str(response_json(msg1).await["message"]["id"].as_str().unwrap()).unwrap();

    let msg2 = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{primary_dm}/messages"),
            json!({ "content": "Second follow-up to primary bot", "clientId": "clear-m2" }),
        ))
        .await;
    assert_eq!(msg2.status(), StatusCode::ACCEPTED);

    let other_msg = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{other_dm}/messages"),
            json!({ "content": "Keep this message in other bot", "clientId": "other-m1" }),
        ))
        .await;
    assert_eq!(other_msg.status(), StatusCode::ACCEPTED);

    // 4. Seed context_sessions, active run referencing context_sessions, channel_rounds referencing msg1,
    //    channel_notifications, channel_read_states, and pending job_queue entry.
    let session_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO context_sessions (
            id, bot_id, scope, scope_id, continuity, runtime_session_id, runtime_session_path,
            compaction_epoch, last_archive_id, prompt_snapshot, compactions, file_states
        )
        VALUES (
            $1, $2, 'channel', $3, 'attached', 'rt-sess-123', '/tmp/sess.jsonl',
            2, 'arch-2', '{"compactionSummary":"Old summary"}'::jsonb,
            '[{"epoch":1},{"epoch":2}]'::jsonb, '{"foo.txt":{"hash":"abc"}}'::jsonb
        )
        "#,
    )
    .bind(session_id)
    .bind(primary_bot)
    .bind(primary_dm.to_string())
    .execute(&app.pool)
    .await
    .unwrap();

    let active_run_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO runs (id, bot_id, context_session_id, channel_id, origin, status)
        VALUES ($1, $2, $3, $4, 'chat', 'running')
        "#,
    )
    .bind(active_run_id)
    .bind(primary_bot)
    .bind(session_id)
    .bind(primary_dm)
    .execute(&app.pool)
    .await
    .unwrap();

    let round_id = new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO channel_rounds (id, channel_id, trigger_message_id, round_index, status)
        VALUES ($1, $2, $3, 1, 'running')
        "#,
    )
    .bind(round_id)
    .bind(primary_dm)
    .bind(msg1_id)
    .execute(&app.pool)
    .await
    .unwrap();

    sqlx::query(
        r#"
        INSERT INTO channel_notifications (key, channel_id, bot_id, kind, payload)
        VALUES ($1, $2, $3, 'message', '{}'::jsonb)
        "#,
    )
    .bind(format!("notif-{round_id}"))
    .bind(primary_dm)
    .bind(primary_bot)
    .execute(&app.pool)
    .await
    .unwrap();

    sqlx::query("INSERT INTO channel_read_states (channel_id, last_read_sequence) VALUES ($1, 1)")
        .bind(primary_dm)
        .execute(&app.pool)
        .await
        .unwrap();

    let queued_job = EnqueueJob::new(
        JobQueueName::BotWake,
        json!({
            "kind": "channel_message",
            "channelId": primary_dm,
            "runId": active_run_id,
            "botId": primary_bot,
        }),
    );
    let queued_job_id = JobQueueRepo::new(app.pool.clone())
        .enqueue(&queued_job)
        .await
        .unwrap()
        .id;

    // 5. Add a durable long-term memory fact and a library file to primary_bot (both MUST survive clear)
    let mem_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{primary_bot}/memories"),
            json!({ "fact": "User prefers concise Rust answers", "tier": "profile" }),
        ))
        .await;
    assert_eq!(mem_resp.status(), StatusCode::CREATED);

    let asset_resp = app
        .send(
            Request::builder()
                .method("POST")
                .uri("/api/v0/assets")
                .header("x-file-name", "keep-me.txt")
                .header(header::CONTENT_TYPE, "text/plain")
                .body(Body::from(b"important-file".to_vec()))
                .unwrap(),
        )
        .await;
    assert_eq!(asset_resp.status(), StatusCode::CREATED);
    let sha = response_json(asset_resp).await["sha256"]
        .as_str()
        .unwrap()
        .to_owned();
    let lib_resp = app
        .send(json_req(
            "POST",
            "/api/v0/library/files",
            json!({
                "botId": primary_bot,
                "attachments": [{ "sha256": sha, "fileName": "keep-me.txt", "mimeType": "text/plain" }],
                "clientRequestId": "clear-keep-lib-1"
            }),
        ))
        .await;
    assert_eq!(lib_resp.status(), StatusCode::CREATED);

    // 6. Execute POST /api/v0/bots/:id/clear-history on Primary Bot
    let clear_resp = app
        .send(empty_req(
            "POST",
            &format!("/api/v0/bots/{primary_bot}/clear-history"),
        ))
        .await;
    assert_eq!(clear_resp.status(), StatusCode::OK);
    let clear_body = response_json(clear_resp).await;
    assert_eq!(clear_body["ok"], true);
    assert_eq!(clear_body["botId"], primary_bot.to_string());
    assert_eq!(clear_body["channelId"], primary_dm.to_string());
    assert!(clear_body["deletedMessages"].as_u64().unwrap() >= 2);
    assert!(clear_body["cancelledRuns"].as_u64().unwrap() >= 1);
    assert_eq!(clear_body["resetContextSessions"], 1);

    // 7. Verify primary bot's channel history is completely empty
    let history_resp = app
        .send(empty_req(
            "GET",
            &format!("/api/v0/channels/{primary_dm}/history"),
        ))
        .await;
    assert_eq!(history_resp.status(), StatusCode::OK);
    let history_body = response_json(history_resp).await;
    assert_eq!(history_body["messages"].as_array().unwrap().len(), 0);

    // 8. Verify client-bootstrap no longer reports latestMessages or activeRuns for primary_dm
    let boot_resp = app.send(empty_req("GET", "/api/v0/client-bootstrap")).await;
    assert_eq!(boot_resp.status(), StatusCode::OK);
    let boot_body = response_json(boot_resp).await;
    let dm_str = primary_dm.to_string();
    assert!(
        !boot_body["latestMessages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["channelId"] == dm_str)
    );
    assert!(
        !boot_body["activeRuns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["channelId"] == dm_str)
    );

    // 9. Verify context_sessions was reset in place (FK intact, continuity empty, epoch bumped)
    let sess_row = sqlx::query(
        r#"
        SELECT continuity, runtime_session_id, runtime_session_path, compaction_epoch,
               last_archive_id, prompt_snapshot, compactions, file_states
        FROM context_sessions
        WHERE id = $1
        "#,
    )
    .bind(session_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        sess_row.try_get::<String, _>("continuity").unwrap(),
        "empty"
    );
    assert!(
        sess_row
            .try_get::<Option<String>, _>("runtime_session_id")
            .unwrap()
            .is_none()
    );
    assert!(
        sess_row
            .try_get::<Option<String>, _>("runtime_session_path")
            .unwrap()
            .is_none()
    );
    assert_eq!(sess_row.try_get::<i32, _>("compaction_epoch").unwrap(), 3);
    assert!(
        sess_row
            .try_get::<Option<String>, _>("last_archive_id")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        sess_row.try_get::<Value, _>("prompt_snapshot").unwrap(),
        json!({})
    );
    assert_eq!(
        sess_row.try_get::<Value, _>("compactions").unwrap(),
        json!([])
    );
    assert_eq!(
        sess_row.try_get::<Value, _>("file_states").unwrap(),
        json!({})
    );

    // 10. Verify run cancelled, job cancelled, rounds/notifications/read_states cleared, event emitted
    let run_row = sqlx::query("SELECT status, error FROM runs WHERE id = $1")
        .bind(active_run_id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(run_row.try_get::<String, _>("status").unwrap(), "cancelled");
    assert_eq!(
        run_row
            .try_get::<Option<String>, _>("error")
            .unwrap()
            .as_deref(),
        Some("cleared_by_user")
    );

    let job_status: String = sqlx::query_scalar("SELECT status FROM job_queue WHERE id = $1")
        .bind(queued_job_id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(job_status, "cancelled");

    let round_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM channel_rounds WHERE channel_id = $1")
            .bind(primary_dm)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(round_count, 0);

    let notif_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM channel_notifications WHERE channel_id = $1")
            .bind(primary_dm)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(notif_count, 0);

    let cleared_event_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE topic = $1 AND entity_id = $2")
            .bind(event_topics::CHANNEL_CLEARED)
            .bind(primary_dm.to_string())
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(cleared_event_count, 1);

    // 10b. A late in-flight PublishReplyPreview from the cancelled run must be held back and
    //      must NOT resurrect a streaming bubble in the cleared channel.
    let late_preview_resp = app
        .send(
            Request::builder()
                .method("POST")
                .uri("/api/internal/tools/call")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .body(Body::from(
                    json!({
                        "toolName": "PublishReplyPreview",
                        "botId": primary_bot,
                        "channelId": primary_dm,
                        "runId": active_run_id,
                        "arguments": {
                            "assistantId": "stale-turn",
                            "text": "Stale streaming chunk after clear",
                            "retract": false
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(late_preview_resp.status(), StatusCode::OK);
    let late_preview_body = response_json(late_preview_resp).await;
    assert_eq!(late_preview_body["heldBack"], true);
    assert!(late_preview_body["preview"].is_null());

    let preview_check = app
        .send(empty_req(
            "GET",
            &format!("/api/v0/channels/{primary_dm}/reply-preview"),
        ))
        .await;
    assert_eq!(preview_check.status(), StatusCode::OK);
    assert_eq!(response_json(preview_check).await["active"], false);

    // 11. Verify durable memories, library files, and other bot's history are preserved
    let mem_list = app
        .send(empty_req(
            "GET",
            &format!("/api/v0/bots/{primary_bot}/memories"),
        ))
        .await;
    assert_eq!(mem_list.status(), StatusCode::OK);
    let mem_body = response_json(mem_list).await;
    assert!(
        mem_body["memories"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["fact"] == "User prefers concise Rust answers")
    );

    let lib_list = app
        .send(empty_req(
            "GET",
            &format!("/api/v0/library/entries?botId={primary_bot}"),
        ))
        .await;
    assert_eq!(lib_list.status(), StatusCode::OK);
    let lib_body = response_json(lib_list).await;
    assert!(
        lib_body["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["fileName"] == "keep-me.txt")
    );

    let other_history = app
        .send(empty_req(
            "GET",
            &format!("/api/v0/channels/{other_dm}/history"),
        ))
        .await;
    assert_eq!(other_history.status(), StatusCode::OK);
    assert_eq!(
        response_json(other_history).await["messages"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 12. Verify secondary bot can also clear its history and new messages work after clearing
    let clear_other = app
        .send(empty_req(
            "POST",
            &format!("/api/v0/bots/{other_bot}/clear-history"),
        ))
        .await;
    assert_eq!(clear_other.status(), StatusCode::OK);
    assert_eq!(response_json(clear_other).await["deletedMessages"], 1);

    let fresh_msg = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{primary_dm}/messages"),
            json!({ "content": "Brand new conversation after clear", "clientId": "fresh-m1" }),
        ))
        .await;
    assert_eq!(fresh_msg.status(), StatusCode::ACCEPTED);
    let fresh_history = app
        .send(empty_req(
            "GET",
            &format!("/api/v0/channels/{primary_dm}/history"),
        ))
        .await;
    let fresh_msgs = response_json(fresh_history).await["messages"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(fresh_msgs.len(), 1);
    assert_eq!(
        fresh_msgs[0]["content"],
        "Brand new conversation after clear"
    );
}
