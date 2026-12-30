//! Real PG17 integration tests for Spec 023 (Server REST API, Internal Subagent Tools Parity,
//! Temporary Sessions Lifecycle, Bootstrap & Legacy Event Compatibility, and Enterprise Guards).

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use botseat_core::enums::{BotTaskStatus, MemoryScope, MemoryTier, MemoryVisibility};
use botseat_db::{AddMemoryInput, Spec005MemoryRepo, Spec023Repo};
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
        .header("x-botseat-capabilities", "parallelTasksV1")
        .header(
            "x-botseat-client-capabilities",
            "space_isolation_v1,hide_model_settings_v1,enterprise_disconnect_fail_closed_v1,bot_ownership_guard_v1,parallelTasksV1",
        )
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn get_req(uri: &str, with_parallel_cap: bool) -> Request<Body> {
    let mut builder = Request::builder().method("GET").uri(uri);
    if with_parallel_cap {
        builder = builder.header("x-botseat-capabilities", "parallelTasksV1");
    }
    builder.body(Body::empty()).unwrap()
}

fn internal_tool_req(
    app: &TestApp,
    bot_id: &str,
    channel_id: Option<&str>,
    user_message_id: Option<&str>,
    run_origin: &str,
    tool_name: &str,
    args: Value,
) -> Request<Body> {
    let mut payload = json!({
        "toolName": tool_name,
        "botId": bot_id,
        "runOrigin": run_origin,
        "arguments": args,
    });
    if let Some(cid) = channel_id {
        payload["channelId"] = json!(cid);
    }
    if let Some(mid) = user_message_id {
        payload["userMessageId"] = json!(mid);
    }
    Request::builder()
        .method("POST")
        .uri("/api/internal/tools/call")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::AUTHORIZATION,
            format!(
                "Bearer {}",
                app.state.config.control_token.as_deref().unwrap_or("")
            ),
        )
        .body(Body::from(payload.to_string()))
        .unwrap()
}

#[tokio::test]
async fn parallel_tasks_rest_lifecycle_steering_stop_view_share_and_dedupe() {
    let app = personal_app_no_auth().await;

    let bot_res = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({ "name": "哆哆" })))
            .await,
    )
    .await;
    let bot_id = bot_res["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_res["dmChannelId"].as_str().unwrap().to_owned();

    // 1. Quick-dispatch background task #1 (`POST /api/v0/bots/:id/tasks`) -> 201 Created
    let create_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/tasks"),
            json!({
                "prompt": "调研三家竞品最新报价并汇总表格",
                "clientId": "quick-task-1",
                "originChannelId": dm_id,
                "title": "竞品调研"
            }),
        ))
        .await;
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let created = response_json(create_resp).await;
    let task1_id = created["taskId"].as_str().unwrap().to_owned();
    assert_eq!(created["duplicate"], false);

    // Retry with identical clientId -> 200 OK idempotent duplicate
    let retry_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/tasks"),
            json!({
                "prompt": "调研三家竞品最新报价并汇总表格",
                "clientId": "quick-task-1",
                "originChannelId": dm_id,
                "title": "竞品调研"
            }),
        ))
        .await;
    assert_eq!(retry_resp.status(), StatusCode::OK);
    let retried = response_json(retry_resp).await;
    assert_eq!(retried["taskId"], task1_id);
    assert_eq!(retried["duplicate"], true);

    // Quick task anchor must NEVER appear in chat history or bootstrap latestMessages,
    // and must NOT enqueue a foreground user_turn wake.
    let hist = response_json(
        app.send(get_req(&format!("/api/v0/channels/{dm_id}/history"), true))
            .await,
    )
    .await;
    assert!(
        hist["messages"].as_array().unwrap().is_empty(),
        "task_anchor system row must stay invisible in channel history"
    );
    let user_turn_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot_wake' AND payload->>'kind' = 'user_turn'",
    )
    .fetch_one(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(user_turn_count, 0, "quick task must not enqueue user_turn");

    // 2. Quick-dispatch sibling task #2
    let task2_res = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/tasks"),
            json!({
                "prompt": "整理本周供应商邮件",
                "clientId": "quick-task-2",
                "originChannelId": dm_id,
                "title": "邮件整理"
            }),
        ))
        .await,
    )
    .await;
    let task2_id = task2_res["taskId"].as_str().unwrap().to_owned();

    // 3. List tasks & send targeted steering to task #1
    let listed = response_json(
        app.send(get_req(&format!("/api/v0/bots/{bot_id}/tasks"), true))
            .await,
    )
    .await;
    assert_eq!(listed["tasks"].as_array().unwrap().len(), 2);

    let steer_res = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/tasks/{task1_id}/messages"),
            json!({
                "content": "重点对比企业版年付价格",
                "clientId": "steer-1",
                "generation": 1
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(steer_res["delivery"], "queued");
    assert_eq!(steer_res["duplicate"], false);

    // 4. Transition task #1 to completed, mark viewed, and idempotently share back to DM
    let repo = Spec023Repo::new(app.state.pool.clone());
    let task1_uuid = Uuid::parse_str(&task1_id).unwrap();
    let updated = repo
        .transition_task_fenced(
            task1_uuid,
            1,
            1,
            BotTaskStatus::Completed,
            None,
            Some("三家竞品年付报价对比完成：A=9900, B=12800, C=8600"),
            None,
            None,
        )
        .await
        .unwrap();
    assert!(updated.is_some());

    let detail = response_json(
        app.send(get_req(
            &format!("/api/v0/bots/{bot_id}/tasks/{task1_id}"),
            true,
        ))
        .await,
    )
    .await;
    assert_eq!(detail["task"]["hasUnreadResult"], true);

    let viewed = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/tasks/{task1_id}/view"),
            json!({ "generation": 1 }),
        ))
        .await,
    )
    .await;
    assert_eq!(viewed["task"]["hasUnreadResult"], false);

    let share1 = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/tasks/{task1_id}/share"),
            json!({ "generation": 1 }),
        ))
        .await,
    )
    .await;
    assert_eq!(share1["duplicate"], false);
    let share2 = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/tasks/{task1_id}/share"),
            json!({ "generation": 1 }),
        ))
        .await,
    )
    .await;
    assert_eq!(share2["duplicate"], true);
    assert_eq!(share1["message"]["id"], share2["message"]["id"]);

    // 5. Explicit follow-up on completed task #1 resumes with SAME taskId and generation=2
    let resume_res = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/tasks/{task1_id}/messages"),
            json!({
                "content": "再补一列开源替代方案",
                "clientId": "steer-resume-1",
                "generation": 1
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(resume_res["delivery"], "resumed");
    assert_eq!(resume_res["task"]["id"], task1_id);
    assert_eq!(resume_res["task"]["generation"], 2);
    assert_eq!(resume_res["task"]["status"], "queued");

    // 6. Stop ONLY task #1 -> task #2 MUST remain queued/untouched!
    let stop_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/tasks/{task1_id}/stop"),
            json!({ "generation": 2 }),
        ))
        .await;
    assert_eq!(stop_resp.status(), StatusCode::OK);
    let stop_json = response_json(stop_resp).await;
    assert_eq!(stop_json["task"]["status"], "cancelled");

    let task2_after = response_json(
        app.send(get_req(
            &format!("/api/v0/bots/{bot_id}/tasks/{task2_id}"),
            true,
        ))
        .await,
    )
    .await;
    assert_eq!(
        task2_after["task"]["status"], "queued",
        "stopping task #1 must NEVER cancel sibling task #2"
    );
}

#[tokio::test]
async fn internal_subagent_tools_parity_dual_naming_targeted_stop_and_enterprise_guard() {
    let app = personal_app_no_auth().await;

    let bot_res = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({ "name": "小飞" })))
            .await,
    )
    .await;
    let bot_id = bot_res["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_res["dmChannelId"].as_str().unwrap().to_owned();

    // Send a user message so `Task` binds `origin_message_id`
    let msg_res = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/channels/{dm_id}/messages"),
            json!({ "content": "帮我同时调研竞品和整理报表", "clientId": "u-msg-1" }),
        ))
        .await,
    )
    .await;
    let user_msg_id = msg_res["message"]["id"].as_str().unwrap().to_owned();

    // 1. User-facing `Task` creates BOTH subagent & durable `bot_tasks`
    let t1_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            Some(&user_msg_id),
            "user",
            "Task",
            json!({
                "description": "竞品调研",
                "prompt": "调研三家竞品定价",
                "subagent_type": "executor"
            }),
        ))
        .await;
    assert_eq!(t1_resp.status(), StatusCode::OK);
    let t1 = response_json(t1_resp).await;
    let sub1_id = t1["subagentId"].as_str().unwrap().to_owned();
    assert!(t1["taskId"].as_str().is_some());

    let t2_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            Some(&user_msg_id),
            "user",
            "Task",
            json!({
                "description": "报表整理",
                "prompt": "汇总月度报表",
                "subagentType": "knowledgeWork"
            }),
        ))
        .await;
    assert_eq!(t2_resp.status(), StatusCode::OK);
    let t2 = response_json(t2_resp).await;
    let sub2_id = t2["subagentId"].as_str().unwrap().to_owned();

    // 2. Auxiliary routine `Task` stays invisible (no `bot_tasks` row created)
    let aux_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "routine",
            "Task",
            json!({
                "description": "内部辅助抓取",
                "prompt": "定时任务内部辅助"
            }),
        ))
        .await;
    assert_eq!(aux_resp.status(), StatusCode::OK);
    let aux = response_json(aux_resp).await;
    assert!(
        aux.get("taskId").is_none() || aux["taskId"].is_null(),
        "auxiliary routine subagent must NOT create a user-visible bot_tasks row"
    );

    // 3. `CheckSubagent` supports snake_case, camelCase, and omitted-all list
    let check_snake = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "user",
            "CheckSubagent",
            json!({ "subagent_id": sub1_id }),
        ))
        .await,
    )
    .await;
    assert_eq!(check_snake["subagent"]["id"], sub1_id);

    let check_camel = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "user",
            "CheckSubagent",
            json!({ "subagentId": sub2_id }),
        ))
        .await,
    )
    .await;
    assert_eq!(check_camel["subagent"]["id"], sub2_id);

    let check_all = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "user",
            "CheckSubagent",
            json!({}),
        ))
        .await,
    )
    .await;
    assert!(check_all["subagents"].as_array().unwrap().len() >= 2);

    // 4. `MessageSubagent` persists into `subagent_messages`
    let msg_sub = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "user",
            "MessageSubagent",
            json!({ "subagent_id": sub1_id, "message": "加上美元汇率换算" }),
        ))
        .await;
    assert_eq!(msg_sub.status(), StatusCode::OK);

    // 5. `StopSubagent` mutual exclusion + targeted stop preserves sibling
    let bad_stop = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "user",
            "StopSubagent",
            json!({ "subagentId": sub1_id, "all": true }),
        ))
        .await;
    assert_eq!(bad_stop.status(), StatusCode::BAD_REQUEST);

    let stop1 = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "user",
            "StopSubagent",
            json!({ "subagentId": sub1_id }),
        ))
        .await;
    assert_eq!(stop1.status(), StatusCode::OK);

    // Messaging stopped subagent #1 returns 409 `subagent_already_finished`
    let msg_stopped = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "user",
            "MessageSubagent",
            json!({ "subagentId": sub1_id, "message": "还能收到吗" }),
        ))
        .await;
    assert_eq!(msg_stopped.status(), StatusCode::CONFLICT);

    // Subagent #2 is still active until explicit `all: true`
    let check2 = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "user",
            "CheckSubagent",
            json!({ "subagentId": sub2_id }),
        ))
        .await,
    )
    .await;
    assert_eq!(check2["subagent"]["status"], "queued");

    let stop_all = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "user",
            "StopSubagent",
            json!({ "all": true }),
        ))
        .await;
    assert_eq!(stop_all.status(), StatusCode::OK);

    // 6. Enterprise space rejects model/executorProfile overrides on `POST /tasks` AND internal `Task`
    let ent_app = TestApp::new_enterprise("ent-spec023", None).await;
    let ent_user_id = "ent-emp-1".to_owned();
    let now = chrono::Utc::now();
    botseat_db::IdentityRepo::new(ent_app.state.pool.clone())
        .upsert_user(&botseat_core::models::User {
            id: ent_user_id.clone(),
            username: Some("emp1".to_owned()),
            display_name: Some("Employee 1".to_owned()),
            email: Some("emp1@corp.test".to_owned()),
            account_source: "local".into(),
            password_hash: None,
            password_algo: botseat_core::enums::PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let (_, ent_token) =
        botseat_server::auth::session::issue_local_session(&ent_app.state.pool, &ent_user_id)
            .await
            .unwrap();
    let ent_bot_resp = ent_app
        .send(
            Request::builder()
                .method("POST")
                .uri("/api/v0/bots")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {ent_token}"))
                .header(
                    "x-botseat-client-capabilities",
                    format!("{},parallelTasksV1", common::ENTERPRISE_CAPS_HEADER),
                )
                .body(Body::from(json!({ "name": "企助" }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(ent_bot_resp.status(), StatusCode::CREATED);
    let ent_bot = response_json(ent_bot_resp).await;
    let ent_bot_id = ent_bot["bot"]["id"].as_str().unwrap().to_owned();
    let ent_dm_id = ent_bot["dmChannelId"].as_str().unwrap().to_owned();

    let override_resp = ent_app
        .send(
            Request::builder()
                .method("POST")
                .uri(format!("/api/v0/bots/{ent_bot_id}/tasks"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {ent_token}"))
                .header(
                    "x-botseat-client-capabilities",
                    format!("{},parallelTasksV1", common::ENTERPRISE_CAPS_HEADER),
                )
                .body(Body::from(
                    json!({
                        "prompt": "尝试自定义模型",
                        "clientId": "ent-override-1",
                        "model": "gpt-4o"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(override_resp.status(), StatusCode::FORBIDDEN);

    let tool_override_resp = ent_app
        .send(internal_tool_req(
            &ent_app,
            &ent_bot_id,
            Some(&ent_dm_id),
            None,
            "user",
            "Task",
            json!({
                "description": "越权模型",
                "prompt": "尝试用自定义模型跑子代理",
                "model": "gpt-4o"
            }),
        ))
        .await;
    assert_eq!(tool_override_resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn side_chats_lifecycle_bootstrap_legacy_event_filter_and_running_delete() {
    let app = personal_app_no_auth().await;

    let bot_res = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({ "name": "哆哆" })))
            .await,
    )
    .await;
    let bot_id = bot_res["bot"]["id"].as_str().unwrap().to_owned();
    let bot_uuid = Uuid::parse_str(&bot_id).unwrap();
    let dm_id = bot_res["dmChannelId"].as_str().unwrap().to_owned();

    // Seed primary DM message + shared long-term memory
    let dm_msg_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{dm_id}/messages"),
            json!({ "content": "主私聊重要记录", "clientId": "dm-msg-1" }),
        ))
        .await;
    assert_eq!(dm_msg_resp.status(), StatusCode::ACCEPTED);

    let mem_repo = Spec005MemoryRepo::new(app.state.pool.clone());
    let (mem_fact, _, _) = mem_repo
        .add_memory_fact(&AddMemoryInput {
            bot_id: Some(bot_uuid),
            owner_user_id: "default-owner".to_owned(),
            scope: MemoryScope::Agent,
            tier: MemoryTier::Profile,
            visibility_class: MemoryVisibility::BusinessApproved,
            fact: "用户偏好简洁要点回复".to_owned(),
            logical_id: Some("pref-concise".to_owned()),
            importance: 0.9,
            origin: "user".to_owned(),
            source: "test".to_owned(),
            run_id: None,
            actor_user_id: Some("default-owner".to_owned()),
            ownership_epoch: 1,
            reason: None,
        })
        .await
        .unwrap();

    // Snapshot baseline event cursor before creating temporary session
    let boot_before =
        response_json(app.send(get_req("/api/v0/client-bootstrap", false)).await).await;
    let cursor_before = boot_before["cursor"].as_str().unwrap().to_owned();

    // 1. Create temporary session with initialMessage -> auto-named, 201 Created, idempotent retry
    let sc_resp = app
        .send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/side-chats"),
            json!({
                "clientId": "sc-create-1",
                "initialMessage": "对比三家供应商本季度报价明细"
            }),
        ))
        .await;
    assert_eq!(sc_resp.status(), StatusCode::CREATED);
    let sc_json = response_json(sc_resp).await;
    let sc_id = sc_json["sideChat"]["channelId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        sc_json["sideChat"]["name"]
            .as_str()
            .unwrap()
            .contains("对比三家供应商")
    );
    assert_eq!(sc_json["sideChat"]["isOpen"], true);

    // 2. Bootstrap & `/api/v0/channels` MUST exclude `bot_side_chat`
    let boot_after =
        response_json(app.send(get_req("/api/v0/client-bootstrap", false)).await).await;
    assert!(
        !boot_after["channels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == sc_id || c["kind"] == "bot_side_chat"),
        "bootstrap.channels must NEVER expose bot_side_chat"
    );
    assert!(
        !boot_after["latestMessages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["channelId"] == sc_id),
        "bootstrap.latestMessages must NEVER expose bot_side_chat"
    );
    assert_eq!(boot_after["bots"][0]["dmChannelId"], dm_id);

    // 3. Legacy event poll (no `parallelTasksV1`) hides `side_chat.*` and `bot_side_chat` messages;
    //    capable client receives them!
    let legacy_poll = response_json(
        app.send(get_req(
            &format!("/api/v0/events/poll?after={cursor_before}&waitMs=0"),
            false,
        ))
        .await,
    )
    .await;
    for ev in legacy_poll["events"].as_array().unwrap() {
        let topic = ev["topic"].as_str().unwrap();
        assert!(
            !topic.starts_with("side_chat.") && !topic.starts_with("bot_task."),
            "legacy client must not receive Spec 023 topic {topic}"
        );
        assert_ne!(
            ev["payload"]["channelId"].as_str(),
            Some(sc_id.as_str()),
            "legacy client must not receive bot_side_chat message events"
        );
    }

    let modern_poll = response_json(
        app.send(get_req(
            &format!(
                "/api/v0/events/poll?after={cursor_before}&waitMs=0&capabilities=parallelTasksV1"
            ),
            true,
        ))
        .await,
    )
    .await;
    assert!(
        modern_poll["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ev| ev["topic"] == "side_chat.created"),
        "parallelTasksV1 client must receive side_chat.created"
    );

    // 4. Spawn a background task originating in the temporary session, then close (`isOpen=false`)
    //    and verify the task keeps running!
    let sc_task = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/bots/{bot_id}/tasks"),
            json!({
                "prompt": "分析供应商历史折扣",
                "clientId": "sc-task-1",
                "originChannelId": sc_id,
                "title": "折扣分析"
            }),
        ))
        .await,
    )
    .await;
    let sc_task_id = sc_task["taskId"].as_str().unwrap().to_owned();

    let closed = response_json(
        app.send(json_req(
            "PATCH",
            &format!("/api/v0/bots/{bot_id}/side-chats/{sc_id}"),
            json!({ "name": "供应商报价", "isOpen": false }),
        ))
        .await,
    )
    .await;
    assert_eq!(closed["sideChat"]["name"], "供应商报价");
    assert_eq!(closed["sideChat"]["isOpen"], false);

    let sc_task_status = response_json(
        app.send(get_req(
            &format!("/api/v0/bots/{bot_id}/tasks/{sc_task_id}"),
            true,
        ))
        .await,
    )
    .await;
    assert_eq!(
        sc_task_status["task"]["status"], "queued",
        "closing a temporary session must NEVER cancel its active tasks"
    );

    // 5. Delete running temporary session -> 200 OK, zero FK errors, DM & shared memory intact!
    let del_resp = app
        .send(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/v0/bots/{bot_id}/side-chats/{sc_id}"))
                .header("x-botseat-capabilities", "parallelTasksV1")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(del_resp.status(), StatusCode::OK);
    let del_json = response_json(del_resp).await;
    assert_eq!(del_json["deleted"], true);

    // Verify channel & task removed, while DM message & memory_facts remain intact
    let remaining_sc: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM channels WHERE id = $1")
        .bind(Uuid::parse_str(&sc_id).unwrap())
        .fetch_one(&app.state.pool)
        .await
        .unwrap();
    assert_eq!(remaining_sc, 0);

    let dm_hist = response_json(
        app.send(get_req(&format!("/api/v0/channels/{dm_id}/history"), true))
            .await,
    )
    .await;
    assert_eq!(dm_hist["messages"].as_array().unwrap().len(), 1);
    assert_eq!(dm_hist["messages"][0]["content"], "主私聊重要记录");

    let mem_still_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memory_facts WHERE id = $1)")
            .bind(mem_fact.id)
            .fetch_one(&app.state.pool)
            .await
            .unwrap();
    assert!(
        mem_still_exists,
        "deleting a temporary session must NEVER delete shared long-term memory_facts"
    );
}
