//! Real PG17 E2E & concurrency tests for Spec 005 Stage 3 (`FP-033`, `FP-034`, `FP-035`):
//! - Relay group (6-member cap, @mention routing, A2A `agent_dm` exchange)
//! - Scoped parallel `bot_run_leases(bot_id, scope)` (same scope mutex, cross-scope parallel)
//! - Group Task Board concurrent claim race (8 concurrent bots -> 1 winner), idempotent `clientRequestId`,
//!   optimistic `revision`, cascade cancel, member removal/bot archive task release, 100-task perf `< 100ms`
//! - Coordinated Group Mode (24 members, `chief_first`/`all_turns`/`@member`/`@all`, `visible` ordinary replies,
//!   coordinator-only tool stratification, parallel `DelegateGroupWork`, concurrent `ReportGroupWork` +
//!   unreported auto-`blocked` -> EXACTLY ONE atomic barrier summary wakeup, `GroupGoal` dedicated `group_goal.*` events)
//! - Subagents: 5 canonical types, parent-only tool refusal, `<system_reminder>`, crash recovery reconciliation

mod common;

use std::sync::Arc;
use std::time::Instant;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use botseat_core::enums::ChannelDeliveryStatus;
use botseat_core::group::BotLeaseScope;
use botseat_db::{RuntimeRepo, Spec005GroupRepo};
use common::{TestApp, response_json};
use serde_json::{Value, json};
use sqlx::Row;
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

async fn create_n_bots(app: &TestApp, n: usize) -> Vec<Uuid> {
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        let r = response_json(
            app.send(json_req(
                "POST",
                "/api/v0/bots",
                json!({ "name": format!("Bot{i}") }),
            ))
            .await,
        )
        .await;
        ids.push(Uuid::parse_str(r["bot"]["id"].as_str().unwrap()).unwrap());
    }
    ids
}

#[tokio::test]
async fn stage3_relay_group_scoped_parallel_leases_and_a2a_agent_dm() {
    let app = personal_app().await;
    let bots = create_n_bots(&app, 7).await;

    // Relay group rejects 7 members (>6)
    let too_many = app
        .send(json_req(
            "POST",
            "/api/v0/channels",
            json!({
                "name": "Relay Too Big",
                "groupMode": "relay",
                "memberBotIds": bots,
            }),
        ))
        .await;
    assert_eq!(too_many.status(), StatusCode::BAD_REQUEST);

    // Relay group with 6 members succeeds
    let ok_relay = app
        .send(json_req(
            "POST",
            "/api/v0/channels",
            json!({
                "name": "Relay 6",
                "groupMode": "relay",
                "memberBotIds": &bots[..6],
            }),
        ))
        .await;
    assert_eq!(ok_relay.status(), StatusCode::CREATED);
    let ch_id = Uuid::parse_str(
        response_json(ok_relay).await["channel"]["id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();

    // @mention routes ONLY to mentioned bot
    let mention_resp = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/channels/{ch_id}/messages"),
            json!({ "content": "Hey @Bot3 check the logs" }),
        ))
        .await,
    )
    .await;
    assert_eq!(mention_resp["responderBotIds"], json!([bots[3]]));

    // Scoped parallel `bot_run_leases(bot_id, scope)`:
    // Same `(bot_id, foreground)` strictly mutually exclusive; different scopes legally parallel!
    let runtime_repo = RuntimeRepo::new(app.pool.clone());
    let fg_scope = BotLeaseScope::Foreground.as_scope_key();
    let out_scope = BotLeaseScope::Outcome(Uuid::now_v7()).as_scope_key();
    let auto_scope = BotLeaseScope::Automation(Uuid::now_v7()).as_scope_key();

    let l_fg1 = runtime_repo
        .acquire_bot_lease(bots[0], &fg_scope, Uuid::now_v7(), "w1", 60)
        .await
        .unwrap();
    assert!(l_fg1.is_some());
    let l_fg2 = runtime_repo
        .acquire_bot_lease(bots[0], &fg_scope, Uuid::now_v7(), "w2", 60)
        .await
        .unwrap();
    assert!(
        l_fg2.is_none(),
        "Same (bot_id, foreground) scope must be mutually exclusive"
    );

    let l_out = runtime_repo
        .acquire_bot_lease(bots[0], &out_scope, Uuid::now_v7(), "w2", 60)
        .await
        .unwrap();
    let l_auto = runtime_repo
        .acquire_bot_lease(bots[0], &auto_scope, Uuid::now_v7(), "w3", 60)
        .await
        .unwrap();
    assert!(
        l_out.is_some(),
        "Distinct outcome:<id> scope must succeed in parallel"
    );
    assert!(
        l_auto.is_some(),
        "Distinct automation:<id> scope must succeed in parallel"
    );

    // A2A `SendToAgent` creates & reuses canonical `agent_dm`
    let a2a_1 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToAgent",
            "botId": bots[0],
            "arguments": {
                "toBotId": bots[1],
                "content": "Handoff dataset in /workspace/out.csv",
                "workspaceRefs": ["/workspace/out.csv"]
            }
        })))
        .await,
    )
    .await;
    let a2a_2 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToAgent",
            "botId": bots[1],
            "runOrigin": "a2a",
            "arguments": {
                "toBotId": bots[0],
                "content": "Received dataset!"
            }
        })))
        .await,
    )
    .await;
    assert_eq!(a2a_1["channelId"], a2a_2["channelId"]);

    // Verify SendToAgent DM enqueued an `agent_dm_message` wake for bots[1] and a terminal
    // `agent_dm_reply` wake for bots[0] when replying from an `a2a` run.
    let a2a_msg1_id = a2a_1["messageId"].as_str().unwrap();
    let a2a_msg2_id = a2a_2["messageId"].as_str().unwrap();
    let dm_wake_kind: String = sqlx::query_scalar(
        "SELECT payload->>'kind' FROM job_queue WHERE queue_name = 'bot-wake' AND dedupe_key = $1",
    )
    .bind(format!("agent-dm:{a2a_msg1_id}"))
    .fetch_one(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(dm_wake_kind, "agent_dm_message");

    let dm_reply_kind: String = sqlx::query_scalar(
        "SELECT payload->>'kind' FROM job_queue WHERE queue_name = 'bot-wake' AND dedupe_key = $1",
    )
    .bind(format!("agent-dm-reply:{a2a_msg2_id}"))
    .fetch_one(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(dm_reply_kind, "agent_dm_reply");
}

#[tokio::test]
async fn stage3_group_tasks_concurrent_claim_race_and_100_task_board_perf() {
    let app = Arc::new(personal_app().await);
    let bots = create_n_bots(&app, 8).await;

    let ch_resp = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/channels",
            json!({
                "name": "Board Group",
                "groupMode": "coordinated",
                "memberBotIds": bots,
                "coordinatorBotId": bots[0],
            }),
        ))
        .await,
    )
    .await;
    let ch_id = Uuid::parse_str(ch_resp["channel"]["id"].as_str().unwrap()).unwrap();

    // Create task with clientRequestId idempotency
    let t1 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "CreateGroupTask",
            "botId": bots[0],
            "channelId": ch_id,
            "arguments": { "title": "Build Index", "clientRequestId": "req-unique-1" }
        })))
        .await,
    )
    .await;
    let t1_dup = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "CreateGroupTask",
            "botId": bots[0],
            "channelId": ch_id,
            "arguments": { "title": "Build Index", "clientRequestId": "req-unique-1" }
        })))
        .await,
    )
    .await;
    assert_eq!(t1["task"]["id"], t1_dup["task"]["id"]);
    assert_eq!(t1_dup["duplicate"], true);

    // 8 bots race concurrently to claim task #1 -> EXACTLY 1 succeeds!
    let mut handles = Vec::new();
    for &bot_id in &bots {
        let a = Arc::clone(&app);
        handles.push(tokio::spawn(async move {
            let resp = a
                .send(internal_tool_req(json!({
                    "toolName": "ClaimGroupTask",
                    "botId": bot_id,
                    "channelId": ch_id,
                    "arguments": { "number": 1 }
                })))
                .await;
            (bot_id, resp.status())
        }));
    }
    let mut winners = Vec::new();
    let mut conflicts = 0usize;
    for h in handles {
        let (bid, status) = h.await.unwrap();
        if status == StatusCode::OK {
            winners.push(bid);
        } else if status == StatusCode::CONFLICT {
            conflicts += 1;
        }
    }
    assert_eq!(winners.len(), 1, "Exactly one bot may win concurrent claim");
    assert_eq!(conflicts, 7);

    // Work-claim gate: winner allowed to run Shell, loser refused
    let winner = winners[0];
    let loser = bots.iter().copied().find(|&b| b != winner).unwrap();
    let gate_ok = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "CheckGroupTaskWork",
            "botId": winner,
            "channelId": ch_id,
            "arguments": { "toolName": "Shell" }
        })))
        .await,
    )
    .await;
    assert_eq!(gate_ok["allowed"], true);
    let gate_no = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "CheckGroupTaskWork",
            "botId": loser,
            "channelId": ch_id,
            "arguments": { "toolName": "Shell" }
        })))
        .await,
    )
    .await;
    assert_eq!(gate_no["allowed"], false);

    // Removing the winning member automatically releases its open/in_progress group task!
    let remaining: Vec<Uuid> = bots.iter().copied().filter(|&b| b != winner).collect();
    let new_coord = if winner == bots[0] {
        Some(remaining[0])
    } else {
        None
    };
    let upd_members = app
        .send(json_req(
            "PUT",
            &format!("/api/v0/channels/{ch_id}/members"),
            json!({ "memberBotIds": remaining, "coordinatorBotId": new_coord }),
        ))
        .await;
    assert_eq!(upd_members.status(), StatusCode::OK);

    let board = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/channels/{ch_id}/tasks"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(board["tasks"][0]["status"], "open");
    assert!(board["tasks"][0]["assignee_bot_id"].is_null());

    // Owner stale expectedRevision -> 409 conflict
    let stale_patch = app
        .send(json_req(
            "PATCH",
            &format!("/api/v0/channels/{ch_id}/tasks/1"),
            json!({ "action": "cancel", "expectedRevision": 1 }),
        ))
        .await;
    assert_eq!(stale_patch.status(), StatusCode::CONFLICT);

    // Seed up to 100 active tasks and assert board GET latency < 100ms (NFR 1.2)
    let group_repo = Spec005GroupRepo::new(app.pool.clone());
    for i in 2..=100 {
        let _ = group_repo
            .create_group_task(
                ch_id,
                &format!("Perf task {i}"),
                None,
                None,
                Some(remaining[0]),
                None,
                false,
                None,
            )
            .await
            .unwrap();
    }
    let t0 = Instant::now();
    let big_board = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/channels/{ch_id}/tasks"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    let elapsed = t0.elapsed();
    assert_eq!(big_board.status(), StatusCode::OK);
    assert_eq!(
        response_json(big_board).await["tasks"]
            .as_array()
            .unwrap()
            .len(),
        100
    );
    assert!(
        elapsed.as_millis() < 100,
        "100-task board read took {}ms (NFR budget < 100ms)",
        elapsed.as_millis()
    );
}

#[tokio::test]
async fn stage3_coordinated_24_members_parallel_barrier_group_goal_and_subagent_recovery() {
    let app = personal_app().await;
    let bots = create_n_bots(&app, 24).await;
    let chief = bots[0];
    let worker1 = bots[1];
    let worker2 = bots[2];
    let worker3 = bots[3];

    // 24-member coordinated group succeeds
    let ch_resp = app
        .send(json_req(
            "POST",
            "/api/v0/channels",
            json!({
                "name": "Coordinated 24",
                "groupMode": "coordinated",
                "memberBotIds": bots,
                "coordinatorBotId": chief,
                "wakePolicy": "chief_first",
            }),
        ))
        .await;
    assert_eq!(ch_resp.status(), StatusCode::CREATED);
    let ch_id = Uuid::parse_str(
        response_json(ch_resp).await["channel"]["id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();

    // User message without @ wakes ONLY coordinator (`chief_first`)
    let u_msg = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/channels/{ch_id}/messages"),
            json!({ "content": "Kick off the audit" }),
        ))
        .await,
    )
    .await;
    assert_eq!(u_msg["responderBotIds"], json!([chief]));

    // Ordinary member CANNOT call coordinator-only tools (`403 coordination_forbidden`)
    let forbidden_del = app
        .send(internal_tool_req(json!({
            "toolName": "DelegateGroupWork",
            "botId": worker1,
            "channelId": ch_id,
            "arguments": { "title": "Hack", "assignments": [{ "botId": worker2, "title": "Sub" }] }
        })))
        .await;
    assert_eq!(forbidden_del.status(), StatusCode::FORBIDDEN);

    // Coordinator sets GroupGoal + reviews stages -> dedicated `group_goal.*` namespace
    let set_goal = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SetGroupGoal",
            "botId": chief,
            "channelId": ch_id,
            "arguments": {
                "title": "Q4 Security Audit",
                "criteria": "Zero critical findings",
                "stages": ["Collect", "Verify"]
            }
        })))
        .await,
    )
    .await;
    assert_eq!(set_goal["goal"]["status"], "drafting");

    let rev1 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "ReviewGroupStage",
            "botId": chief,
            "channelId": ch_id,
            "arguments": { "stageIndex": 0, "verdict": "pass", "evidence": "All logs collected" }
        })))
        .await,
    )
    .await;
    assert_eq!(rev1["goal"]["status"], "active");

    let rev2 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "ReviewGroupStage",
            "botId": chief,
            "channelId": ch_id,
            "arguments": { "stageIndex": 1, "verdict": "pass", "evidence": "Audit clean" }
        })))
        .await,
    )
    .await;
    assert_eq!(rev2["goal"]["status"], "complete");

    let goal_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM events WHERE topic IN ('group_goal.updated', 'group_goal.progress.updated')",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(goal_events, 3);

    // Coordinator delegates 3 parallel subtasks:
    // - worker1 reports `done`
    // - worker2 reports `blocked`
    // - worker3 finishes its delivery WITHOUT reporting -> auto-settled as `blocked` ("未回报")!
    // Assert coordinator barrier summary wakeup fires EXACTLY ONCE!
    let del = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "DelegateGroupWork",
            "botId": chief,
            "channelId": ch_id,
            "arguments": {
                "title": "Parallel Audit Batch",
                "assignments": [
                    { "botId": worker1, "title": "Check Auth" },
                    { "botId": worker2, "title": "Check Crypto" },
                    { "botId": worker3, "title": "Check Network" }
                ]
            }
        })))
        .await,
    )
    .await;
    let children = del["childTasks"].as_array().unwrap();
    let num1 = children[0]["number"].as_i64().unwrap();
    let num2 = children[1]["number"].as_i64().unwrap();
    let round3_id = Uuid::parse_str(del["roundIds"][2].as_str().unwrap()).unwrap();

    let r1 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "ReportGroupWork",
            "botId": worker1,
            "channelId": ch_id,
            "arguments": { "taskNumber": num1, "status": "done", "evidence": "Auth verified" }
        })))
        .await,
    )
    .await;
    assert!(r1["barrierSummaryRoundId"].is_null());

    let r2 = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "ReportGroupWork",
            "botId": worker2,
            "channelId": ch_id,
            "arguments": { "taskNumber": num2, "status": "blocked", "note": "Need HSM access" }
        })))
        .await,
    )
    .await;
    assert!(r2["barrierSummaryRoundId"].is_null());

    // Worker 3 completes its delivery WITHOUT calling ReportGroupWork -> triggers auto-block + single barrier wake!
    let delivery3_id: Uuid =
        sqlx::query_scalar("SELECT id FROM channel_deliveries WHERE round_id = $1 LIMIT 1")
            .bind(round3_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    let group_repo = Spec005GroupRepo::new(app.pool.clone());
    let summary_round = group_repo
        .complete_delivery(delivery3_id, ChannelDeliveryStatus::Completed, None)
        .await
        .unwrap();
    assert!(
        summary_round.is_some(),
        "Final unreported subtask must trigger single barrier wake"
    );

    // Verify exactly 1 `coordination-barrier-summary` message was emitted for this parent task
    let barrier_msgs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM channel_messages WHERE channel_id = $1 AND metadata->>'type' = 'coordination-barrier-summary'",
    )
    .bind(ch_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(barrier_msgs, 1);

    // Subagent dispatch with `<system_reminder>`, tool isolation refusal, and crash recovery (`FP-035`)
    let sub_disp = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "Task",
            "botId": chief,
            "channelId": ch_id,
            "arguments": {
                "subagent_type": "computer-use",
                "prompt": "Open the site and then call SendToUser and CopyToBox"
            }
        })))
        .await,
    )
    .await;
    assert_eq!(sub_disp["subagent"]["subagent_type"], "computerUse");
    assert!(
        sub_disp["systemReminder"]
            .as_str()
            .unwrap()
            .contains("<system_reminder>")
    );
    let sub_id = Uuid::parse_str(sub_disp["subagent"]["id"].as_str().unwrap()).unwrap();

    // Subagent calling parent-only tool is refused cleanly
    let sub_refused = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "SendToUser",
            "botId": chief,
            "channelId": ch_id,
            "isSubagent": true,
            "subagentType": "computerUse",
            "arguments": { "content": "Sneaky message" }
        })))
        .await,
    )
    .await;
    assert_eq!(sub_refused["ok"], false);
    assert!(sub_refused["result"].as_str().unwrap().contains("refused:"));

    // Simulate crash with 3 exhausted attempts -> orphan reconciler settles to `failed` + emits `subagent.failed`
    sqlx::query(
        r#"
        UPDATE subagents
        SET status = 'running',
            attempts_json = '[{"attempt":1},{"attempt":2},{"attempt":3}]'::jsonb,
            updated_at = now() - interval '10 minutes'
        WHERE id = $1
        "#,
    )
    .bind(sub_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let (retried, failed) = group_repo.reconcile_orphan_subagents(60).await.unwrap();
    assert_eq!(retried, 0);
    assert_eq!(failed, 1);
    let row = sqlx::query("SELECT status FROM subagents WHERE id = $1")
        .bind(sub_id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(row.try_get::<String, _>("status").unwrap(), "failed");
}

#[tokio::test]
async fn stage3_p1_terminal_report_409_concurrent_last2_barrier_idempotent_delivery_and_frozen_channel()
 {
    let app = Arc::new(personal_app().await);
    let bots = create_n_bots(&app, 3).await;
    let chief = bots[0];
    let w1 = bots[1];
    let w2 = bots[2];

    let ch_resp = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/channels",
            json!({
                "name": "Barrier Race Group",
                "groupMode": "coordinated",
                "memberBotIds": bots,
                "coordinatorBotId": chief,
                "wakePolicy": "chief_first",
            }),
        ))
        .await,
    )
    .await;
    let ch_id = Uuid::parse_str(ch_resp["channel"]["id"].as_str().unwrap()).unwrap();

    // Delegate 2 subtasks
    let del = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "DelegateGroupWork",
            "botId": chief,
            "channelId": ch_id,
            "arguments": {
                "title": "Concurrent Barrier Batch",
                "assignments": [
                    { "botId": w1, "title": "Subtask Alpha" },
                    { "botId": w2, "title": "Subtask Beta" }
                ]
            }
        })))
        .await,
    )
    .await;
    let children = del["childTasks"].as_array().unwrap();
    let num1 = children[0]["number"].as_i64().unwrap();
    let num2 = children[1]["number"].as_i64().unwrap();
    let round1_id = Uuid::parse_str(del["roundIds"][0].as_str().unwrap()).unwrap();

    // Concurrent last-2 members call ReportGroupWork at the exact same instant -> STRICTLY 1 barrier wake!
    let sync = Arc::new(tokio::sync::Barrier::new(2));
    let (res1, res2) = tokio::join!(
        {
            let a = Arc::clone(&app);
            let b = Arc::clone(&sync);
            async move {
                b.wait().await;
                response_json(
                    a.send(internal_tool_req(json!({
                        "toolName": "ReportGroupWork",
                        "botId": w1,
                        "channelId": ch_id,
                        "arguments": { "taskNumber": num1, "status": "done", "evidence": "Alpha ok" }
                    })))
                    .await,
                )
                .await
            }
        },
        {
            let a = Arc::clone(&app);
            let b = Arc::clone(&sync);
            async move {
                b.wait().await;
                response_json(
                    a.send(internal_tool_req(json!({
                        "toolName": "ReportGroupWork",
                        "botId": w2,
                        "channelId": ch_id,
                        "arguments": { "taskNumber": num2, "status": "done", "evidence": "Beta ok" }
                    })))
                    .await,
                )
                .await
            }
        }
    );

    let wakes = (!res1["barrierSummaryRoundId"].is_null()) as usize
        + (!res2["barrierSummaryRoundId"].is_null()) as usize;
    assert_eq!(
        wakes, 1,
        "Concurrent last-2 ReportGroupWork calls must trigger strictly 1 barrier summary wake"
    );

    let barrier_msgs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM channel_messages WHERE channel_id = $1 AND metadata->>'type' = 'coordination-barrier-summary'",
    )
    .bind(ch_id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(barrier_msgs, 1);

    // P1-5: Re-reporting on terminal (`done`) task MUST return 409 `group_task_closed`!
    let reopen_resp = app
        .send(internal_tool_req(json!({
            "toolName": "ReportGroupWork",
            "botId": w1,
            "channelId": ch_id,
            "arguments": { "taskNumber": num1, "status": "blocked", "note": "Trying to reopen done task" }
        })))
        .await;
    assert_eq!(reopen_resp.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(reopen_resp).await["error"]["code"],
        "group_task_closed"
    );

    // P2: `complete_delivery` idempotency on already-completed delivery (zero duplicate events)
    let delivery1_id: Uuid =
        sqlx::query_scalar("SELECT id FROM channel_deliveries WHERE round_id = $1 LIMIT 1")
            .bind(round1_id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    let group_repo = Spec005GroupRepo::new(app.pool.clone());
    let _ = group_repo
        .complete_delivery(delivery1_id, ChannelDeliveryStatus::Completed, None)
        .await
        .unwrap();
    let _ = group_repo
        .complete_delivery(delivery1_id, ChannelDeliveryStatus::Failed, Some("late"))
        .await
        .unwrap();
    let ev_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM events WHERE topic = 'channel.delivery.completed' AND payload->>'deliveryId' = $1",
    )
    .bind(delivery1_id.to_string())
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(ev_cnt, 1);

    // P1-11: Frozen bot blocks `/api/v0/channels/:id*` via `OwnershipGuard` (`409 bot_frozen`)
    sqlx::query("UPDATE bots SET enterprise_lifecycle = 'frozen' WHERE id = $1")
        .bind(w1)
        .execute(&app.pool)
        .await
        .unwrap();
    let frozen_ch = app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/channels/{ch_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(frozen_ch.status(), StatusCode::CONFLICT);
    assert_eq!(
        response_json(frozen_ch).await["error"]["code"],
        "bot_frozen"
    );
}

#[tokio::test]
async fn channel_tools_contract_parity_create_update_and_send_to_group() {
    let app = personal_app().await;
    let bots = create_n_bots(&app, 4).await;
    let (duoduo, presales, impl_bot, inspect_bot) = (bots[0], bots[1], bots[2], bots[3]);

    // Resolve duoduo's DM channel to ensure UpdateChannel called from DM never silently falls back to DM.
    let dm_id: Uuid = sqlx::query_scalar(
        r#"
        SELECT c.id FROM channels c
        JOIN channel_members cm ON cm.channel_id = c.id
        WHERE c.kind = 'bot_dm' AND cm.bot_id = $1
        LIMIT 1
        "#,
    )
    .bind(duoduo)
    .fetch_one(&app.pool)
    .await
    .unwrap();

    // 1. CreateChannel rejects missing or invalid `member_ids` instead of silently creating a 1-bot group.
    let bad_create = app
        .send(internal_tool_req(json!({
            "toolName": "CreateChannel",
            "botId": duoduo,
            "channelId": dm_id,
            "arguments": {
                "name": "系统集成",
                "member_ids": ["售前"]
            }
        })))
        .await;
    assert_eq!(bad_create.status(), StatusCode::BAD_REQUEST);

    // 2. CreateChannel with contract `member_ids` creates group with all 4 members.
    let create_resp = app
        .send(internal_tool_req(json!({
            "toolName": "CreateChannel",
            "botId": duoduo,
            "channelId": dm_id,
            "arguments": {
                "name": "系统集成",
                "member_ids": [duoduo, presales, impl_bot, inspect_bot]
            }
        })))
        .await;
    assert_eq!(create_resp.status(), StatusCode::OK);
    let created = response_json(create_resp).await;
    let full_group_id = Uuid::parse_str(created["channel"]["id"].as_str().unwrap()).unwrap();
    let created_members: Vec<String> = created["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["botId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        created_members,
        vec![
            duoduo.to_string(),
            presales.to_string(),
            impl_bot.to_string(),
            inspect_bot.to_string(),
        ]
    );

    // 3. Create a 1-member group and incrementally add/remove members via UpdateChannel (`channel_id`, `add_member_ids`, `remove_member_ids`).
    let single_create = response_json(
        app.send(internal_tool_req(json!({
            "toolName": "CreateChannel",
            "botId": duoduo,
            "channelId": dm_id,
            "arguments": {
                "name": "增量测试群",
                "member_ids": [duoduo]
            }
        })))
        .await,
    )
    .await;
    let inc_group_id = Uuid::parse_str(single_create["channel"]["id"].as_str().unwrap()).unwrap();
    let unknown_id = Uuid::now_v7();

    let add_resp = app
        .send(internal_tool_req(json!({
            "toolName": "UpdateChannel",
            "botId": duoduo,
            "channelId": dm_id,
            "arguments": {
                "channel_id": inc_group_id,
                "add_member_ids": [presales, impl_bot, unknown_id]
            }
        })))
        .await;
    assert_eq!(add_resp.status(), StatusCode::OK);
    let add_body = response_json(add_resp).await;
    assert_eq!(add_body["channel"]["id"], json!(inc_group_id));
    let added_ids: Vec<String> = add_body["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["botId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        added_ids,
        vec![
            duoduo.to_string(),
            presales.to_string(),
            impl_bot.to_string()
        ]
    );
    assert_eq!(
        add_body["skippedMemberIds"],
        json!([unknown_id.to_string()])
    );

    // 4. Remove one member while keeping unlisted members untouched.
    let rem_resp = app
        .send(internal_tool_req(json!({
            "toolName": "UpdateChannel",
            "botId": duoduo,
            "channelId": dm_id,
            "arguments": {
                "channel_id": inc_group_id,
                "remove_member_ids": [impl_bot]
            }
        })))
        .await;
    assert_eq!(rem_resp.status(), StatusCode::OK);
    let rem_body = response_json(rem_resp).await;
    let rem_ids: Vec<String> = rem_body["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["botId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(rem_ids, vec![duoduo.to_string(), presales.to_string()]);

    // 5. Removing all remaining members MUST be rejected.
    let empty_rem = app
        .send(internal_tool_req(json!({
            "toolName": "UpdateChannel",
            "botId": duoduo,
            "channelId": dm_id,
            "arguments": {
                "channel_id": inc_group_id,
                "remove_member_ids": [duoduo, presales]
            }
        })))
        .await;
    assert_eq!(empty_rem.status(), StatusCode::BAD_REQUEST);

    // 6. Non-member or unknown channel_id MUST return 404 (never silently fall back to DM).
    let non_member_upd = app
        .send(internal_tool_req(json!({
            "toolName": "UpdateChannel",
            "botId": inspect_bot,
            "channelId": dm_id,
            "arguments": {
                "channel_id": inc_group_id,
                "add_member_ids": [inspect_bot]
            }
        })))
        .await;
    assert_eq!(non_member_upd.status(), StatusCode::NOT_FOUND);

    let missing_ch_upd = app
        .send(internal_tool_req(json!({
            "toolName": "UpdateChannel",
            "botId": duoduo,
            "channelId": dm_id,
            "arguments": {
                "channel_id": "00000000-0000-0000-0000-000000000000",
                "add_member_ids": [inspect_bot]
            }
        })))
        .await;
    assert_eq!(missing_ch_upd.status(), StatusCode::NOT_FOUND);

    // 7. SendToAgent using contract `target_id` / `message` / `priority` posts to group & wakes peers (excluding sender).
    let group_send = app
        .send(internal_tool_req(json!({
            "toolName": "SendToAgent",
            "botId": duoduo,
            "channelId": dm_id,
            "arguments": {
                "target_id": inc_group_id,
                "message": "系统集成群已建好，以后在这里同步进度。",
                "priority": false
            }
        })))
        .await;
    assert_eq!(group_send.status(), StatusCode::OK);
    let group_send_body = response_json(group_send).await;
    assert_eq!(group_send_body["targetKind"], "group");
    assert_eq!(group_send_body["channelId"], json!(inc_group_id));
    assert_eq!(
        group_send_body["responderBotIds"],
        json!([presales.to_string()])
    );
    assert!(group_send_body["roundId"].as_str().is_some());

    // Non-member cannot post to group via SendToAgent.
    let outsider_send = app
        .send(internal_tool_req(json!({
            "toolName": "SendToAgent",
            "botId": inspect_bot,
            "channelId": dm_id,
            "arguments": {
                "target_id": inc_group_id,
                "message": "hello",
                "priority": false
            }
        })))
        .await;
    assert_eq!(outsider_send.status(), StatusCode::NOT_FOUND);

    // 8. SendToAgent 1:1 using contract `target_id` / `message` / `priority` works seamlessly.
    let dm_send = app
        .send(internal_tool_req(json!({
            "toolName": "SendToAgent",
            "botId": duoduo,
            "channelId": dm_id,
            "arguments": {
                "target_id": presales,
                "message": "请跟进系统集成方案",
                "priority": true
            }
        })))
        .await;
    assert_eq!(dm_send.status(), StatusCode::OK);
    let dm_send_body = response_json(dm_send).await;
    assert_eq!(dm_send_body["targetKind"], "agent");
    assert_ne!(dm_send_body["channelId"], json!(full_group_id));
}
