//! Real PG17 E2E & concurrency integration tests for Spec 005 Stage 2 (`FP-030`, `FP-031`, `FP-032`):
//! - `directTextReply` streaming preview `< 50 ms`, silent-reply prefix holdback & suppression, preview retraction
//! - History cursor pagination, message context window, `/api/v0/conversations/:id`, delivery lookup
//! - Question Card atomic lifecycle & 5-way concurrency races (duplicate answer, dismiss, duplicate clientId retry,
//!   superseded, branch scope isolation)
//! - User Forms & Process Secrets zero-plaintext leakage assertions (`channel_messages`, `events`, receipts)
//! - Presentation cards (`presentation` v1) + plugin JSON place/route reference index & bot overrides

mod common;

use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use botseat_db::Spec005ChatRepo;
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

fn json_req(method: &str, uri: &str, body: Value) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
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

#[tokio::test]
async fn stage2_direct_text_preview_silent_reply_and_chat_basics() {
    let app = personal_app().await;
    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Chat Bot" }),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_res["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(bot_res["dmChannelId"].as_str().unwrap()).unwrap();

    // 1. Streaming preview holds back potential silent prefix, then publishes real text in < 50ms
    let held = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "PublishReplyPreview",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": { "assistantId": "a1", "text": "NO_REP" }
        })))
        .await,
    )
    .await;
    assert_eq!(held["heldBack"], true);

    let t0 = Instant::now();
    let published = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "PublishReplyPreview",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": { "assistantId": "a1", "text": "Hello from direct streaming!" }
        })))
        .await,
    )
    .await;
    assert!(
        t0.elapsed().as_millis() < 50,
        "Preview publish exceeded 50ms budget: {}ms",
        t0.elapsed().as_millis()
    );
    assert_eq!(published["heldBack"], false);
    assert_eq!(published["preview"]["clientId"], "text:a1");

    let preview_resp = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v0/channels/{dm_id}/reply-preview?timeout_ms=100"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(preview_resp.status(), StatusCode::OK);
    assert_eq!(
        preview_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let preview_json = response_json(preview_resp).await;
    assert_eq!(preview_json["text"], "Hello from direct streaming!");

    // Retract preview on error/stop
    let retracted = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "PublishReplyPreview",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": { "assistantId": "a1", "retract": true }
        })))
        .await,
    )
    .await;
    assert_eq!(retracted["preview"]["retracted"], true);
    assert_eq!(retracted["preview"]["active"], false);

    // 2. Silent reply suppressed completely (never written to channel_messages)
    let silent = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": { "content": "（这条刚报过，不重复。）" }
        })))
        .await,
    )
    .await;
    assert_eq!(silent["suppressed"], true);

    // 3. Conversations aggregate endpoint + history + context + delivery lookup
    let conv_send = app
        .send(json_req(
            "POST",
            &format!("/api/conversations/{bot_id}/messages"),
            json!({ "content": "Hello via conversation endpoint", "clientId": "cid-100" }),
        ))
        .await;
    assert_eq!(conv_send.status(), StatusCode::ACCEPTED);
    let sent_msg = response_json(conv_send).await;
    let msg_id = sent_msg["message"]["id"].as_str().unwrap();

    let conv_get = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/conversations/{bot_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(conv_get.status(), StatusCode::OK);
    let conv_body = response_json(conv_get).await;
    assert_eq!(conv_body["messages"].as_array().unwrap().len(), 1);

    let delivery = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v0/channels/{dm_id}/message-deliveries/cid-100"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(delivery["delivered"], true);
    assert_eq!(delivery["messageId"], msg_id);

    let ctx = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v0/channel-messages/{msg_id}/context?before=5&after=5"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(ctx["targetMessage"]["id"], msg_id);
}

#[tokio::test]
async fn stage2_question_card_concurrency_races_and_scope_isolation() {
    let app = Arc::new(personal_app().await);
    let bot_res = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({ "name": "Q Bot" })))
            .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_res["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(bot_res["dmChannelId"].as_str().unwrap()).unwrap();

    // Race 1: 5 concurrent widget-response calls on same question card -> EXACTLY 1 wakes bot!
    let q1 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {
                "type": "question",
                "prompt": "Choose deployment target",
                "options": ["staging", "prod"],
                "multiSelect": false
            }
        })))
        .await,
    )
    .await;
    let q1_id = q1["message"]["id"].as_str().unwrap().to_owned();

    let mut handles = Vec::new();
    for i in 0..5 {
        let a = Arc::clone(&app);
        let qid = q1_id.clone();
        handles.push(tokio::spawn(async move {
            let resp = a
                .send(json_req(
                    "POST",
                    &format!("/api/v0/channel-messages/{qid}/widget-response"),
                    json!({ "value": format!("choice-{i}") }),
                ))
                .await;
            response_json(resp).await
        }));
    }
    let mut wake_count = 0usize;
    let mut first_val: Option<Value> = None;
    for h in handles {
        let body = h.await.unwrap();
        if body["botWoken"] == true {
            wake_count += 1;
        }
        let val = body["message"]["metadata"]["widget"]["respondedValue"].clone();
        if let Some(ref fv) = first_val {
            assert_eq!(
                &val, fv,
                "All clients must observe the same authoritative answer"
            );
        } else {
            first_val = Some(val);
        }
    }
    assert_eq!(
        wake_count, 1,
        "Exactly one concurrent response may wake the bot"
    );

    // P1-9: Assert `job_queue` actually received EXACTLY 1 `question_answered` job for Q1,
    // including `replacePrompt: true` and a clear `<system_reminder>` carrying the winning answer!
    let q1_jobs: Vec<Value> = sqlx::query_scalar(
        "SELECT payload FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'question_answered' AND payload->>'messageId' = $1",
    )
    .bind(&q1_id)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        q1_jobs.len(),
        1,
        "Exactly 1 BotWake job must be atomically enqueued for the winning question response"
    );
    assert_eq!(q1_jobs[0]["replacePrompt"], true);
    let winning_answer_str = first_val.as_ref().unwrap().as_str().unwrap();
    assert!(
        q1_jobs[0]["prompt"]
            .as_str()
            .unwrap()
            .contains(winning_answer_str),
        "question_answered BotWake prompt must include the user's selected answer"
    );

    // Race 1B: Concurrent widget-response vs widget-dismiss -> strictly 1 transitions; if dismissed, 0 jobs enqueued; if answered, 1 job enqueued
    let q_race_dis = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": { "type": "question", "prompt": "Answer vs Dismiss", "options": ["yes"] }
        })))
        .await,
    )
    .await;
    let q_rd_id = q_race_dis["message"]["id"].as_str().unwrap().to_owned();
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let (res_ans, res_dis) = tokio::join!(
        {
            let a = Arc::clone(&app);
            let b = Arc::clone(&barrier);
            let id = q_rd_id.clone();
            async move {
                b.wait().await;
                response_json(
                    a.send(json_req(
                        "POST",
                        &format!("/api/v0/channel-messages/{id}/widget-response"),
                        json!({ "value": "yes" }),
                    ))
                    .await,
                )
                .await
            }
        },
        {
            let a = Arc::clone(&app);
            let b = Arc::clone(&barrier);
            let id = q_rd_id.clone();
            async move {
                b.wait().await;
                response_json(
                    a.send(
                        Request::builder()
                            .method("POST")
                            .uri(format!("/api/v0/channel-messages/{id}/widget-dismiss"))
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await,
                )
                .await
            }
        }
    );
    let transitions =
        (res_ans["transitioned"] == true) as usize + (res_dis["transitioned"] == true) as usize;
    assert_eq!(
        transitions, 1,
        "Only one of answer/dismiss may transition the card"
    );
    let rd_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'messageId' = $1",
    )
    .bind(&q_rd_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(rd_jobs, (res_ans["botWoken"] == true) as i64);

    // Race 2: Publish Q2, then publish Q3 -> Q2 automatically superseded; branch Q_branch stays open!
    let branch_root = Uuid::now_v7();
    let q2 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": { "type": "question", "prompt": "Q2 main", "options": ["a"] }
        })))
        .await,
    )
    .await;
    let q2_id = Uuid::parse_str(q2["message"]["id"].as_str().unwrap()).unwrap();

    let q_branch = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {
                "type": "question",
                "prompt": "Q branch",
                "options": ["x"],
                "rootMessageId": branch_root
            }
        })))
        .await,
    )
    .await;
    let q_branch_id = Uuid::parse_str(q_branch["message"]["id"].as_str().unwrap()).unwrap();

    let q3 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": { "type": "question", "prompt": "Q3 main", "options": ["b"] }
        })))
        .await,
    )
    .await;
    assert_eq!(q3["supersededQuestionIds"][0], json!(q2_id));

    // Duplicate clientId retry of an earlier user message MUST NOT dismiss Q3!
    let msg_before = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{dm_id}/messages"),
            json!({ "content": "Normal msg", "clientId": "dup-cid-1" }),
        ))
        .await;
    let mb_body = response_json(msg_before).await;
    assert_eq!(mb_body["dismissedQuestionIds"].as_array().unwrap().len(), 1); // Q3 moved-on!

    // Publish Q4, then replay duplicate `dup-cid-1` -> MUST NOT dismiss Q4!
    let q4 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": { "type": "question", "prompt": "Q4 after dup", "options": ["ok"] }
        })))
        .await,
    )
    .await;
    let q4_id = q4["message"]["id"].as_str().unwrap().to_owned();

    let dup_replay = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/channels/{dm_id}/messages"),
            json!({ "content": "Normal msg", "clientId": "dup-cid-1" }),
        ))
        .await,
    )
    .await;
    assert_eq!(dup_replay["duplicate"], true);
    assert!(
        dup_replay["dismissedQuestionIds"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // P1-9: Verify `bot_dm` user message enqueued EXACTLY 1 `user_turn` BotWake job (duplicate replay enqueued 0 extra)
    let user_turn_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'user_turn' AND payload->>'channelId' = $1",
    )
    .bind(dm_id.to_string())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(user_turn_jobs, 1);

    // Q4 is still open and can be explicitly dismissed without waking bot (and enqueues 0 jobs)
    let dis = response_json(
        app.send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/channel-messages/{q4_id}/widget-dismiss"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(dis["transitioned"], true);
    assert_eq!(dis["botWoken"], false);
    assert_eq!(
        dis["message"]["metadata"]["widget"]["widgetDismissalReason"],
        "dismissed"
    );
    let q4_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'messageId' = $1",
    )
    .bind(&q4_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(q4_jobs, 0);

    // Branch question card was completely unaffected by main timeline messages
    let chat_repo = Spec005ChatRepo::new(app.pool.clone());
    let branch_msg = chat_repo.get_message(q_branch_id).await.unwrap().unwrap();
    assert!(branch_msg.metadata["widget"]["widgetDismissalReason"].is_null());
}

#[tokio::test]
async fn stage2_user_forms_process_secrets_zero_plaintext_and_presentation_references() {
    let app = personal_app().await;
    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "Card Bot" }),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_res["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(bot_res["dmChannelId"].as_str().unwrap()).unwrap();

    // 1. User Form card + submit -> plaintext password NEVER enters channel_messages or events!
    let form_card = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "RequestUserForm",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {
                "title": "Portal Login",
                "instruction": "Enter portal credentials",
                "reason": "Session expired",
                "domain": "portal.example.com",
                "fields": [
                    { "id": "user", "label": "Username", "type": "email", "required": true, "target": "#email" },
                    { "id": "pass", "label": "Password", "type": "password", "required": true, "secret": true, "target": "#pass" }
                ],
                "submitAfterFill": false
            }
        })))
        .await,
    )
    .await;
    let form_mid = form_card["message"]["id"].as_str().unwrap();

    let sensitive_pwd = "MyUltraSecretFormPassword!998877";
    let submit_form = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{form_mid}/user-form"),
            json!({
                "values": {
                    "user": "alice@example.com",
                    "pass": sensitive_pwd
                }
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(submit_form["ok"], true);
    assert_eq!(submit_form["botWoken"], true);
    // P1-10: Without host driverReceipt or live computer fill, must report honest `pending_host_fill` (NEVER fabricate `filled`/`held`)
    assert_eq!(submit_form["status"], "pending_host_fill");
    assert_eq!(submit_form["pendingHostFill"], true);
    assert_eq!(submit_form["receipt"]["submitted"], false);
    assert_eq!(submit_form["receipt"]["fields"][0]["status"], "pending");
    assert_eq!(submit_form["receipt"]["fields"][1]["status"], "pending");
    assert!(!submit_form.to_string().contains(sensitive_pwd));

    // Submitting a user-form card MUST atomically enqueue a `user_form_submitted` BotWake job with ZERO plaintext!
    let form_wake_rows: Vec<(String,)> = sqlx::query_as(
        "SELECT payload::text FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'user_form_submitted' AND payload->>'messageId' = $1",
    )
    .bind(form_mid)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        form_wake_rows.len(),
        1,
        "Exactly 1 `user_form_submitted` BotWake job must be enqueued for the user-form submission"
    );
    assert!(
        !form_wake_rows[0].0.contains(sensitive_pwd)
            && !form_wake_rows[0].0.contains("alice@example.com"),
        "user_form_submitted BotWake payload must NEVER contain plaintext form values"
    );
    assert!(
        form_wake_rows[0].0.contains("pending_host_fill"),
        "user_form_submitted BotWake payload should include allowlisted receipt diagnostic"
    );

    // 1b. With a live target computer configured, submitting a user-form card executes host browser fill
    //     directly, marks status `completed` (not stuck on `pending_host_fill`), and wakes the bot!
    let comp_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO computers (id, owner_user_id, name, role, lifecycle_state, base_url)
        VALUES ($1, 'owner-1', 'Test Computer', 'default', 'ready', 'http://127.0.0.1:28790')
        "#,
    )
    .bind(comp_id)
    .execute(&app.pool)
    .await
    .unwrap();
    app.computer.set_user_form_receipt(Some(json!({
        "submitted": false,
        "fields": [
            { "fieldId": "password", "status": "filled", "diagnostic": "ok" }
        ]
    })));
    let host_form_card = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "RequestUserForm",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {
                "title": "Unraid Host Fill",
                "instruction": "Inject password directly into browser",
                "reason": "auth",
                "domain": "10.255.0.75",
                "fields": [
                    { "id": "password", "label": "Unraid root password", "type": "password", "required": true, "secret": true, "target": "input[name=\"password\"]" }
                ],
                "submitAfterFill": false
            }
        })))
        .await,
    )
    .await;
    let host_form_mid = host_form_card["message"]["id"].as_str().unwrap();
    let host_secret_pwd = "UnraidHostFillSecret!556677";
    let submit_host_form = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{host_form_mid}/user-form"),
            json!({ "values": { "password": host_secret_pwd } }),
        ))
        .await,
    )
    .await;
    assert_eq!(submit_host_form["ok"], true);
    assert_eq!(submit_host_form["status"], "completed");
    assert_eq!(submit_host_form["pendingHostFill"], false);
    assert_eq!(submit_host_form["botWoken"], true);
    assert_eq!(submit_host_form["receipt"]["fields"][0]["status"], "filled");
    assert_eq!(submit_host_form["receipt"]["fields"][0]["diagnostic"], "ok");
    assert!(!submit_host_form.to_string().contains(host_secret_pwd));
    assert_eq!(app.computer.user_form_calls().len(), 1);
    assert_eq!(
        app.computer.user_form_calls()[0].0,
        "http://127.0.0.1:28790"
    );
    let host_wake_rows: Vec<(String,)> = sqlx::query_as(
        "SELECT payload::text FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'user_form_submitted' AND payload->>'messageId' = $1",
    )
    .bind(host_form_mid)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(host_wake_rows.len(), 1);
    assert!(host_wake_rows[0].0.contains("password: filled (ok)"));
    assert!(!host_wake_rows[0].0.contains(host_secret_pwd));
    app.computer.set_user_form_receipt(None);

    // P1-10: Re-submitting the same user-form card MUST fail with 409 `user_form_already_submitted`
    let dup_form = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{form_mid}/user-form"),
            json!({ "values": { "user": "alice@example.com" } }),
        ))
        .await;
    assert_eq!(dup_form.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(dup_form).await["error"]["code"],
        "user_form_already_submitted"
    );

    // P2: Submitting a secret against a non-secret card (`form_mid`) must fail with 400 `not_a_secret_card`
    let wrong_card_sec = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{form_mid}/secret"),
            json!({
                "name": "VENDOR_API_TOKEN",
                "value": "should-fail",
                "botId": bot_id
            }),
        ))
        .await;
    assert_eq!(wrong_card_sec.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(wrong_card_sec).await["error"]["code"],
        "not_a_secret_card"
    );

    // 2. Publish a real Process Secret card -> encrypted in `process_secrets`, NEVER in `channel_messages` or `events`
    let secret_card = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {
                "type": "secret",
                "name": "VENDOR_API_TOKEN",
                "prompt": "Provide your vendor API token"
            }
        })))
        .await,
    )
    .await;
    let secret_mid = secret_card["message"]["id"].as_str().unwrap();

    let secret_val = "sk-live-SUPER-SECRET-TOKEN-XYZ999";
    let sec_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{secret_mid}/secret"),
            json!({
                "name": "VENDOR_API_TOKEN",
                "value": secret_val,
                "botId": bot_id,
                "protected": true
            }),
        ))
        .await;
    assert_eq!(sec_resp.status(), StatusCode::ACCEPTED);

    // Invalid system env var rejected (uppercase & lowercase)
    let bad_sec = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{secret_mid}/secret"),
            json!({ "name": "LD_PRELOAD", "value": "/tmp/evil.so" }),
        ))
        .await;
    assert_eq!(bad_sec.status(), StatusCode::BAD_REQUEST);

    let bad_card_req = app
        .send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {
                "type": "secret",
                "name": "ld_preload",
                "prompt": "Should be rejected"
            }
        })))
        .await;
    assert_eq!(bad_card_req.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        response_json(bad_card_req).await["error"]["code"],
        "process_secret_name_invalid"
    );

    // Lowercase secret name in SendToUser(type='secret') is normalized to uppercase POSIX env var
    let lower_secret_card = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {
                "type": "secret",
                "name": "unraid_root_password",
                "prompt": "Enter Unraid root password"
            }
        })))
        .await,
    )
    .await;
    assert_eq!(lower_secret_card["name"], "UNRAID_ROOT_PASSWORD");
    assert_eq!(
        lower_secret_card["message"]["metadata"]["secretRequest"]["name"],
        "UNRAID_ROOT_PASSWORD"
    );
    let lower_secret_mid = lower_secret_card["message"]["id"].as_str().unwrap();

    // Legacy cards submitting lowercase `name` also normalize cleanly to uppercase on `/secret`
    let unraid_secret_val = "unraid-SUPER-SECRET-XYZ999";
    let lower_sec_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{lower_secret_mid}/secret"),
            json!({
                "name": "unraid_root_password",
                "value": unraid_secret_val,
                "botId": bot_id,
                "protected": true
            }),
        ))
        .await;
    assert_eq!(lower_sec_resp.status(), StatusCode::ACCEPTED);
    let lower_sec_body = response_json(lower_sec_resp).await;
    assert_eq!(lower_sec_body["name"], "UNRAID_ROOT_PASSWORD");
    assert_eq!(lower_sec_body["stored"], true);

    // Assert ZERO plaintext leakage across `channel_messages` AND `events`!
    let leaked_in_msgs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM channel_messages WHERE content LIKE '%998877%' OR metadata::text LIKE '%998877%' OR content LIKE '%XYZ999%' OR metadata::text LIKE '%XYZ999%'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(leaked_in_msgs, 0);

    let leaked_in_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM events WHERE payload::text LIKE '%998877%' OR payload::text LIKE '%XYZ999%'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(leaked_in_events, 0);

    // Submitting a secret card atomically enqueues a `secret_submitted` BotWake job with ZERO plaintext!
    let wake_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT payload->>'secretName', payload::text FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'secret_submitted' AND payload->>'messageId' = $1",
    )
    .bind(lower_secret_mid)
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(
        wake_rows.len(),
        1,
        "Exactly 1 `secret_submitted` BotWake job must be enqueued for the secret card submission"
    );
    assert_eq!(wake_rows[0].0, "UNRAID_ROOT_PASSWORD");
    assert!(
        !wake_rows[0].1.contains("XYZ999") && !wake_rows[0].1.contains(unraid_secret_val),
        "BotWake payload must NEVER contain plaintext secret values"
    );

    // ReadTranscript surfaces redacted secretReceipt status (ZERO plaintext) so the bot knows the card was submitted
    let transcript = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "ReadTranscript",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": { "limit": 20 }
        })))
        .await,
    )
    .await;
    let transcript_rows = transcript["rows"].as_array().unwrap();
    let secret_row = transcript_rows
        .iter()
        .find(|r| r["id"].as_str() == Some(lower_secret_mid))
        .expect("secret card message must appear in ReadTranscript");
    assert_eq!(secret_row["secretReceipt"]["name"], "UNRAID_ROOT_PASSWORD");
    assert_eq!(secret_row["secretReceipt"]["stored"], true);
    assert!(
        secret_row["content"]
            .as_str()
            .unwrap_or_default()
            .contains("UNRAID_ROOT_PASSWORD")
    );
    let host_form_row = transcript_rows
        .iter()
        .find(|r| r["id"].as_str() == Some(host_form_mid))
        .expect("user-form card message must appear in ReadTranscript");
    assert_eq!(
        host_form_row["userFormReceipt"]["fields"][0]["status"],
        "filled"
    );
    assert!(
        host_form_row["content"]
            .as_str()
            .unwrap_or_default()
            .contains("password: filled (ok)")
    );
    assert!(
        !transcript.to_string().contains("XYZ999")
            && !transcript.to_string().contains(host_secret_pwd)
            && !transcript.to_string().contains(sensitive_pwd),
        "ReadTranscript must NEVER contain plaintext secret or form values"
    );

    // Runtime tool ReadProcessSecrets decrypts cleanly from `71 process_secrets`
    let read_sec = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "ReadProcessSecrets",
            "botId": bot_id,
            "arguments": {}
        })))
        .await,
    )
    .await;
    assert_eq!(read_sec["env"]["VENDOR_API_TOKEN"], secret_val);
    assert_eq!(read_sec["env"]["UNRAID_ROOT_PASSWORD"], unraid_secret_val);

    // 3. Presentation card resolving plugin JSON place/route index from `run_items` (`FP-032`)
    let run_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, origin, status) VALUES ($1, $2, $3, 'user', 'running')",
    )
    .bind(run_id)
    .bind(bot_id)
    .bind(dm_id)
    .execute(&app.pool)
    .await
    .unwrap();

    let chat_repo = Spec005ChatRepo::new(app.pool.clone());
    chat_repo
        .record_plugin_tool_result_with_place_index(
            run_id,
            "maps.search",
            &json!({
                "places": [
                    { "id": "tokyo-tower", "name": "Tokyo Tower", "latitude": 35.65858, "longitude": 139.74543 },
                    { "id": "shibuya", "name": "Shibuya Crossing", "latitude": 35.65948, "longitude": 139.70055 }
                ],
                "route": {
                    "id": "route-tokyo",
                    "coordinates": [[139.74543, 35.65858], [139.70055, 35.65948]],
                    "legs": [{ "fromPlaceId": "tokyo-tower", "toPlaceId": "shibuya", "distanceMeters": 4500.0 }]
                }
            }),
        )
        .await
        .unwrap();

    let pres_resp = app
        .send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "runId": run_id,
            "arguments": {
                "type": "presentation",
                "presentation": {
                    "version": 1,
                    "title": "Tokyo Afternoon",
                    "places": [
                        { "id": "tokyo-tower", "notes": "Sunset deck opens at 17:00" },
                        "shibuya"
                    ],
                    "blocks": [
                        { "type": "place_map", "placeIds": ["tokyo-tower", "shibuya"], "route": "route-tokyo" }
                    ]
                }
            }
        })))
        .await;
    assert_eq!(pres_resp.status(), StatusCode::OK);
    let pres_body = response_json(pres_resp).await;
    assert!(
        pres_body["fallbackText"]
            .as_str()
            .unwrap()
            .contains("Tokyo Tower")
    );
    assert!(
        pres_body["fallbackText"]
            .as_str()
            .unwrap()
            .contains("Sunset deck opens at 17:00")
    );
}

#[tokio::test]
async fn stage2_reply_preview_per_bot_retract_reason_and_feature_toggle() {
    let app = personal_app().await;
    let bot_a_res = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({ "name": "Bot A" })))
            .await,
    )
    .await;
    let bot_b_res = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({ "name": "Bot B" })))
            .await,
    )
    .await;
    let bot_a = Uuid::parse_str(bot_a_res["bot"]["id"].as_str().unwrap()).unwrap();
    let bot_b = Uuid::parse_str(bot_b_res["bot"]["id"].as_str().unwrap()).unwrap();

    // Create a shared group channel with both bots
    let group_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/channels",
            json!({ "name": "Preview Group", "memberBotIds": [bot_a, bot_b] }),
        ))
        .await,
    )
    .await;
    let channel_id = Uuid::parse_str(group_res["channel"]["id"].as_str().unwrap()).unwrap();

    // Both bots publish independently; neither overwrites the other
    let t0 = Instant::now();
    let pub_a = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "PublishReplyPreview",
            "botId": bot_a,
            "channelId": channel_id,
            "arguments": { "assistantId": "run-a1", "text": "Draft from A" }
        })))
        .await,
    )
    .await;
    assert!(
        t0.elapsed().as_millis() < 50,
        "PublishReplyPreview with feature setting read exceeded 50ms: {}ms",
        t0.elapsed().as_millis()
    );
    assert_eq!(pub_a["heldBack"], false);
    assert_eq!(pub_a["preview"]["runId"], "run-a1");

    let long_b = "b".repeat(8_200);
    let pub_b = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "PublishReplyPreview",
            "botId": bot_b,
            "channelId": channel_id,
            "arguments": { "assistantId": "run-b1", "text": long_b }
        })))
        .await,
    )
    .await;
    assert_eq!(pub_b["heldBack"], false);
    assert_eq!(pub_b["preview"]["active"], true);
    assert_eq!(pub_b["preview"]["retracted"], false);
    assert_eq!(
        pub_b["preview"]["text"].as_str().unwrap().chars().count(),
        8_000
    );
    assert_eq!(pub_b["preview"]["previews"].as_array().unwrap().len(), 2);

    // Retract bot A with explicit reason; bot B remains active
    let ret_a = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "PublishReplyPreview",
            "botId": bot_a,
            "channelId": channel_id,
            "arguments": { "assistantId": "run-a1", "retract": true, "reason": "stopped" }
        })))
        .await,
    )
    .await;
    assert_eq!(ret_a["preview"]["active"], false);
    assert_eq!(ret_a["preview"]["retracted"], true);
    assert_eq!(ret_a["preview"]["reason"], "stopped");
    let previews = ret_a["preview"]["previews"].as_array().unwrap();
    let b_entry = previews
        .iter()
        .find(|p| p["botId"].as_str() == Some(&bot_b.to_string()))
        .unwrap();
    assert_eq!(b_entry["active"], true);

    // Disable streamBotReplies: new publishes are held back, while retract still succeeds
    let patch_resp = app
        .send(json_req(
            "PATCH",
            "/api/v0/feature-settings",
            json!({ "streamBotReplies": false }),
        ))
        .await;
    assert_eq!(patch_resp.status(), StatusCode::OK);

    let blocked = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "PublishReplyPreview",
            "botId": bot_a,
            "channelId": channel_id,
            "arguments": { "assistantId": "run-a2", "text": "Should not publish" }
        })))
        .await,
    )
    .await;
    assert_eq!(blocked["heldBack"], true);
    assert!(blocked["preview"].is_null());

    let ret_b = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "PublishReplyPreview",
            "botId": bot_b,
            "channelId": channel_id,
            "arguments": { "assistantId": "run-b1", "retract": true, "reason": "delivered" }
        })))
        .await,
    )
    .await;
    assert_eq!(ret_b["preview"]["retracted"], true);
    assert_eq!(ret_b["preview"]["reason"], "delivered");
}

#[tokio::test]
async fn stage2_presentation_chart_data_table_and_stat_tiles_blocks() {
    let app = personal_app().await;
    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "ChartBot" }),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_res["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(bot_res["dmChannelId"].as_str().unwrap()).unwrap();

    // Valid presentation with chart, data_table, and stat_tiles blocks
    let ok_resp = app
        .send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {
                "type": "presentation",
                "clientId": "pres-spec016-1",
                "presentation": {
                    "version": 1,
                    "title": "System Overview",
                    "blocks": [
                        {
                            "type": "chart",
                            "spec": {
                                "type": "hbar",
                                "title": "Memory",
                                "unit": "GB",
                                "data": [
                                    { "label": "Mac Studio", "value": 192, "highlight": true },
                                    { "label": "Mac mini", "value": 64 }
                                ]
                            }
                        },
                        {
                            "type": "data_table",
                            "spec": {
                                "columns": [
                                    { "key": "k", "label": "Workflow" },
                                    { "key": "p", "label": "Progress", "type": "progress" }
                                ],
                                "rows": [{ "k": "Release", "p": 92 }]
                            }
                        },
                        {
                            "type": "stat_tiles",
                            "items": [
                                { "label": "SLA", "value": 99.9, "unit": "%" }
                            ]
                        }
                    ]
                }
            }
        })))
        .await;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let ok_json = response_json(ok_resp).await;
    assert!(ok_json["message"]["id"].is_string());
    let fb = ok_json["fallbackText"].as_str().unwrap();
    assert!(fb.contains("Mac Studio：192 GB"));
    assert!(fb.contains("| Workflow | Progress |"));
    assert!(fb.contains("SLA：99.9%"));

    // Invalid chart series length returns 400 presentation_invalid with details.field
    let bad_resp = app
        .send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {
                "type": "presentation",
                "presentation": {
                    "version": 1,
                    "blocks": [{
                        "type": "chart",
                        "spec": {
                            "type": "line",
                            "categories": ["W1", "W2"],
                            "series": [{ "name": "Latency", "values": [400] }]
                        }
                    }]
                }
            }
        })))
        .await;
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    let bad_json = response_json(bad_resp).await;
    assert_eq!(bad_json["error"]["code"], "presentation_invalid");
    assert_eq!(
        bad_json["error"]["details"]["field"],
        "blocks[0].spec.series[0].values"
    );
}

#[tokio::test]
async fn all_approval_and_external_draft_cards_enqueue_bot_wake_with_context() {
    let app = personal_app().await;

    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "ApprovalWakeBot" }),
        ))
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_res["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(bot_res["dmChannelId"].as_str().unwrap()).unwrap();
    let owner_user_id = bot_res["bot"]["ownerUserId"]
        .as_str()
        .unwrap_or("local-owner")
        .to_owned();

    let plugin_repo = botseat_db::Spec010PluginRepo::new(app.pool.clone());
    let now = chrono::Utc::now();

    // 1. Bitwarden credential read approval card -> approve wakes bot with ReadCredential prompt
    let bw_conn_id = botseat_core::ids::new_uuid_v7();
    let bw_approval_id = botseat_core::ids::new_uuid_v7();
    let bw_msg_id = botseat_core::ids::new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO channel_messages (
            id, channel_id, sender_kind, sender_bot_id, conversation_source,
            content, message_status, metadata, created_at, updated_at
        )
        VALUES ($1, $2, 'agent', $3, 'channel', $4, 'completed', $5, $6, $6)
        "#,
    )
    .bind(bw_msg_id)
    .bind(dm_id)
    .bind(bot_id)
    .bind("Approval requested to read [username, password] for 'Unraid' on 10.255.0.75")
    .bind(json!({
        "type": "credential-read-approval",
        "cardKind": "credential_read_approval",
        "cardState": "pending",
        "approvalId": bw_approval_id,
        "provider": "bitwarden",
        "connectionId": bw_conn_id,
        "itemId": "fb5cb1d5-item",
        "targetHostname": "10.255.0.75",
        "fields": ["username", "password"]
    }))
    .bind(now)
    .execute(&app.pool)
    .await
    .unwrap();

    plugin_repo
        .insert_approval(&botseat_core::models::ApprovalRequest {
            id: bw_approval_id,
            kind: botseat_core::enums::ApprovalKind::BitwardenRead,
            owner_user_id: owner_user_id.clone(),
            bot_id: Some(bot_id),
            run_id: None,
            channel_id: Some(dm_id),
            message_id: Some(bw_msg_id),
            source_call_id: None,
            status: botseat_core::enums::ApprovalStatus::ApprovalPending,
            policy_version: Some(1),
            read_lease_digest: None,
            request_payload: json!({
                "provider": "bitwarden",
                "connectionId": bw_conn_id.to_string(),
                "itemId": "fb5cb1d5-item",
                "itemTitle": "Unraid",
                "targetHostname": "10.255.0.75",
                "fields": ["username", "password"],
                "taskScopeId": "scope-unraid"
            }),
            decision_payload: None,
            expires_at: Some(now + chrono::Duration::minutes(5)),
            decided_at: None,
            consumed_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let approve_resp = app
        .send(json_req(
            "POST",
            &format!("/api/approvals/{bw_approval_id}/approve"),
            json!({}),
        ))
        .await;
    assert_eq!(approve_resp.status(), StatusCode::OK);

    let bw_wake: Value = sqlx::query_scalar(
        "SELECT payload FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'approval_decided' AND payload->>'approvalId' = $1",
    )
    .bind(bw_approval_id.to_string())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(bw_wake["decision"], "approved");
    assert_eq!(bw_wake["channelId"], dm_id.to_string());
    assert_eq!(bw_wake["botId"], bot_id.to_string());
    assert_eq!(bw_wake["replacePrompt"], true);
    let bw_prompt = bw_wake["prompt"].as_str().unwrap();
    assert!(bw_prompt.contains("ReadCredential"));
    assert!(bw_prompt.contains("fb5cb1d5-item"));
    assert!(bw_prompt.contains("10.255.0.75"));

    // ReadTranscript surfaces the settled approval card status!
    let transcript = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "ReadTranscript",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": { "limit": 20 }
        })))
        .await,
    )
    .await;
    let bw_row = transcript["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"].as_str() == Some(&bw_msg_id.to_string()))
        .expect("credential approval message must appear in ReadTranscript");
    assert!(bw_row["content"].as_str().unwrap().contains(&format!(
        "[Approval card status: approved (approvalId: {bw_approval_id})]"
    )));

    // 2. plugin_tool_write deny -> enqueues approval_decided (denied) BotWake
    let pt_approval_id = botseat_core::ids::new_uuid_v7();
    let pt_msg_id = botseat_core::ids::new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO channel_messages (
            id, channel_id, sender_kind, sender_bot_id, conversation_source,
            content, message_status, metadata, created_at, updated_at
        )
        VALUES ($1, $2, 'agent', $3, 'channel', 'Approval required for github:create_issue', 'completed', $4, $5, $5)
        "#,
    )
    .bind(pt_msg_id)
    .bind(dm_id)
    .bind(bot_id)
    .bind(json!({
        "cardType": "plugin-tool-write",
        "cardState": "pending",
        "approvalId": pt_approval_id
    }))
    .bind(now)
    .execute(&app.pool)
    .await
    .unwrap();

    plugin_repo
        .insert_approval(&botseat_core::models::ApprovalRequest {
            id: pt_approval_id,
            kind: botseat_core::enums::ApprovalKind::HostAction,
            owner_user_id: owner_user_id.clone(),
            bot_id: Some(bot_id),
            run_id: None,
            channel_id: Some(dm_id),
            message_id: Some(pt_msg_id),
            source_call_id: Some("call-gh-1".to_owned()),
            status: botseat_core::enums::ApprovalStatus::ApprovalPending,
            policy_version: Some(1),
            read_lease_digest: None,
            request_payload: json!({
                "approvalType": "plugin_tool_write",
                "connectionId": bw_conn_id.to_string(),
                "toolId": "github:create_issue",
                "toolName": "create_issue"
            }),
            decision_payload: None,
            expires_at: Some(now + chrono::Duration::minutes(5)),
            decided_at: None,
            consumed_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let deny_resp = app
        .send(json_req(
            "POST",
            &format!("/api/approvals/{pt_approval_id}/deny"),
            json!({ "note": "hold off" }),
        ))
        .await;
    assert_eq!(deny_resp.status(), StatusCode::OK);

    let pt_wake: Value = sqlx::query_scalar(
        "SELECT payload FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'approval_decided' AND payload->>'approvalId' = $1",
    )
    .bind(pt_approval_id.to_string())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(pt_wake["decision"], "denied");
    assert_eq!(pt_wake["replacePrompt"], true);
    assert!(
        pt_wake["prompt"]
            .as_str()
            .unwrap()
            .contains("github:create_issue")
    );
    assert!(pt_wake["prompt"].as_str().unwrap().contains("hold off"));

    // 3. external-draft cancel -> enqueues external_draft_decided BotWake
    let draft_msg_id = botseat_core::ids::new_uuid_v7();
    let draft_conn_id = botseat_core::ids::new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO channel_messages (
            id, channel_id, sender_kind, sender_bot_id, conversation_source,
            content, message_status, metadata, created_at, updated_at
        )
        VALUES ($1, $2, 'agent', $3, 'channel', 'External email draft: Weekly Update', 'completed', $4, $5, $5)
        "#,
    )
    .bind(draft_msg_id)
    .bind(dm_id)
    .bind(bot_id)
    .bind(json!({
        "type": "external-draft",
        "cardType": "external-draft",
        "cardState": "pending",
        "ownerUserId": owner_user_id,
        "connectionId": draft_conn_id,
        "draft": {
            "to": ["alice@example.com"],
            "subject": "Weekly Update",
            "body": "Hello team"
        }
    }))
    .bind(now)
    .execute(&app.pool)
    .await
    .unwrap();

    let cancel_resp = app
        .send(json_req(
            "POST",
            &format!("/api/channel-messages/{draft_msg_id}/external-draft"),
            json!({ "action": "cancel" }),
        ))
        .await;
    assert_eq!(cancel_resp.status(), StatusCode::OK);

    let draft_wake: Value = sqlx::query_scalar(
        "SELECT payload FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'external_draft_decided' AND payload->>'messageId' = $1",
    )
    .bind(draft_msg_id.to_string())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(draft_wake["cardState"], "dismissed");
    assert_eq!(draft_wake["replacePrompt"], true);
    assert!(
        draft_wake["prompt"]
            .as_str()
            .unwrap()
            .contains("Weekly Update")
    );

    // 4. Activity Panel approve on a pending credential approval -> wakes bot with panel-approve:<id>
    let panel_approval_id = botseat_core::ids::new_uuid_v7();
    let panel_msg_id = botseat_core::ids::new_uuid_v7();
    sqlx::query(
        r#"
        INSERT INTO channel_messages (
            id, channel_id, sender_kind, sender_bot_id, conversation_source,
            content, message_status, metadata, created_at, updated_at
        )
        VALUES ($1, $2, 'agent', $3, 'channel', 'Approval requested via panel', 'completed', $4, $5, $5)
        "#,
    )
    .bind(panel_msg_id)
    .bind(dm_id)
    .bind(bot_id)
    .bind(json!({
        "type": "credential-read-approval",
        "cardKind": "credential_read_approval",
        "cardState": "pending",
        "approvalId": panel_approval_id
    }))
    .bind(now)
    .execute(&app.pool)
    .await
    .unwrap();

    plugin_repo
        .insert_approval(&botseat_core::models::ApprovalRequest {
            id: panel_approval_id,
            kind: botseat_core::enums::ApprovalKind::BitwardenRead,
            owner_user_id: owner_user_id.clone(),
            bot_id: Some(bot_id),
            run_id: None,
            channel_id: Some(dm_id),
            message_id: Some(panel_msg_id),
            source_call_id: None,
            status: botseat_core::enums::ApprovalStatus::ApprovalPending,
            policy_version: Some(1),
            read_lease_digest: None,
            request_payload: json!({
                "provider": "bitwarden",
                "connectionId": bw_conn_id.to_string(),
                "itemId": "panel-item-9",
                "itemTitle": "Panel Login",
                "targetHostname": "panel.example.com",
                "fields": ["password"]
            }),
            decision_payload: None,
            expires_at: Some(now + chrono::Duration::minutes(5)),
            decided_at: None,
            consumed_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let panel_approve = app
        .send(json_req(
            "POST",
            &format!("/api/v0/activity/panel/approvals/{panel_approval_id}/approve"),
            json!({}),
        ))
        .await;
    assert_eq!(panel_approve.status(), StatusCode::OK);

    let panel_wake: Value = sqlx::query_scalar(
        "SELECT payload FROM job_queue WHERE queue_name = 'bot-wake' AND dedupe_key = $1",
    )
    .bind(format!("panel-approve:{panel_approval_id}"))
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(panel_wake["kind"], "approval_decided");
    assert_eq!(panel_wake["decision"], "approved");
    assert_eq!(panel_wake["channelId"], dm_id.to_string());
    assert_eq!(panel_wake["replacePrompt"], true);
    assert!(
        panel_wake["prompt"]
            .as_str()
            .unwrap()
            .contains("panel-item-9")
    );
}
