mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use botseat_core::ids::new_uuid_v7;
use botseat_server::{
    OwnerCredentialsInput, OwnerCredentialsOperation, ServerConfig, TurnCancelOutcome,
    execute_owner_credentials,
};
use common::{TestApp, response_json};
use serde_json::json;
use tempfile::TempDir;
use uuid::Uuid;

async fn setup_bearer_and_owner(app: &TestApp) -> (String, String) {
    execute_owner_credentials(
        &app.pool,
        &OwnerCredentialsInput {
            operation: OwnerCredentialsOperation::Setup,
            username: Some("stopuser".to_owned()),
            password: Some("StopPass123!".to_owned()),
        },
    )
    .await
    .unwrap();
    let resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "stopuser", "password": "StopPass123!"}).to_string(),
                ))
                .unwrap(),
        )
        .await;
    let body = response_json(resp).await;
    (
        body["token"].as_str().unwrap().to_owned(),
        body["user"]["id"].as_str().unwrap().to_owned(),
    )
}

#[tokio::test]
async fn undispatched_run_cancel_advances_group_relay_and_round_stop_handles_stale_and_503_retry() {
    let tmp = TempDir::new().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.path().to_path_buf());
    cfg.computer_base_url = Some("http://mock-comp:8790".to_owned());
    let app = TestApp::with_config(cfg, tmp).await;
    let (bearer, owner_id) = setup_bearer_and_owner(&app).await;

    let bot_a = new_uuid_v7();
    let bot_b = new_uuid_v7();
    for (id, name) in [(bot_a, "BotA"), (bot_b, "BotB")] {
        sqlx::query(
            r#"
            INSERT INTO bots (id, owner_user_id, name, status, onboarding_status, space_type, enterprise_lifecycle, environment_mode)
            VALUES ($1, $2, $3, 'active', 'done', 'personal', 'active', 'default_shared')
            "#,
        )
        .bind(id)
        .bind(&owner_id)
        .bind(name)
        .execute(&app.pool)
        .await
        .unwrap();
    }

    let group_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channels (id, kind, name, group_mode) VALUES ($1, 'group', 'Team', 'relay')",
    )
    .bind(group_id)
    .execute(&app.pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO channel_members (channel_id, bot_id, ordinal) VALUES ($1, $2, 0), ($1, $3, 1)",
    )
    .bind(group_id)
    .bind(bot_a)
    .bind(bot_b)
    .execute(&app.pool)
    .await
    .unwrap();

    let msg_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channel_messages (id, channel_id, sender_kind, content) VALUES ($1, $2, 'user', 'Go team')",
    )
    .bind(msg_id)
    .bind(group_id)
    .execute(&app.pool)
    .await
    .unwrap();

    // 1. Test undispatched 409 dead-zone on single run cancel -> fences DB, follows up turnCancel,
    //    settles delivery_1 as failed/cancelled_by_user, and advances delivery_2 to queued!
    let round1 = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channel_rounds (id, channel_id, trigger_message_id, root_message_id, round_index, status, current_ordinal) VALUES ($1, $2, $3, $3, 1, 'running', 0)",
    )
    .bind(round1)
    .bind(group_id)
    .bind(msg_id)
    .execute(&app.pool)
    .await
    .unwrap();

    let deliv1 = new_uuid_v7();
    let deliv2 = new_uuid_v7();
    let run1 = new_uuid_v7();

    sqlx::query(
        "INSERT INTO channel_deliveries (id, round_id, bot_id, ordinal, status, run_id) VALUES ($1, $3, $4, 0, 'processing', $5), ($2, $3, $6, 1, 'pending', NULL)",
    )
    .bind(deliv1)
    .bind(deliv2)
    .bind(round1)
    .bind(bot_a)
    .bind(run1)
    .bind(bot_b)
    .execute(&app.pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, delivery_id, origin, status) VALUES ($1, $2, $3, $4, 'group', 'running')",
    )
    .bind(run1)
    .bind(bot_a)
    .bind(group_id)
    .bind(deliv1)
    .execute(&app.pool)
    .await
    .unwrap();

    // Add a running background command run_item to test backgroundWorkPending derivation
    sqlx::query(
        "INSERT INTO run_items (id, run_id, sequence, kind, status, payload) VALUES ($1, $2, 1, 'command', 'running', $3)",
    )
    .bind(new_uuid_v7())
    .bind(run1)
    .bind(json!({"command": "sleep 100", "background": true}))
    .execute(&app.pool)
    .await
    .unwrap();

    // Simulate computer returning 409 run_not_dispatched
    app.computer
        .set_cancel_outcome(TurnCancelOutcome::NotDispatched);

    let cancel_resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/runs/{run1}/cancel"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(cancel_resp.status(), StatusCode::OK);
    let cj = response_json(cancel_resp).await;
    assert_eq!(cj["ok"], true);
    assert_eq!(cj["status"], "cancelled");
    assert_eq!(cj["backgroundWorkPending"], true);

    // Must have called cancel_turn twice (initial NotDispatched + follow-up cancel after DB fence)
    assert_eq!(app.computer.calls().len(), 2);

    // Delivery 1 must be failed/cancelled_by_user, Delivery 2 must now be queued to continue relay!
    let d1: (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM channel_deliveries WHERE id = $1")
            .bind(deliv1)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(d1.0, "failed");
    assert_eq!(d1.1.as_deref(), Some("cancelled_by_user"));

    let d2_status: String =
        sqlx::query_scalar("SELECT status FROM channel_deliveries WHERE id = $1")
            .bind(deliv2)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        d2_status, "queued",
        "group relay must advance to next member"
    );

    // 2. Group round stop: stale expectedRunIds returns stale:true without killing new round,
    //    routine rounds & pure queued rounds are untouched, and 503 retries cleanly via channel.round.stopped!
    let run2 = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, delivery_id, origin, status) VALUES ($1, $2, $3, $4, 'group', 'running')",
    )
    .bind(run2)
    .bind(bot_b)
    .bind(group_id)
    .bind(deliv2)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE channel_deliveries SET run_id = $2, status = 'processing' WHERE id = $1")
        .bind(deliv2)
        .bind(run2)
        .execute(&app.pool)
        .await
        .unwrap();

    // Seed a queued follow-up round that MUST be preserved by round/stop
    let queued_msg = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channel_messages (id, channel_id, sender_kind, content) VALUES ($1, $2, 'user', 'Follow up')",
    )
    .bind(queued_msg)
    .bind(group_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let queued_round = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channel_rounds (id, channel_id, trigger_message_id, root_message_id, round_index, status) VALUES ($1, $2, $3, $3, 2, 'queued')",
    )
    .bind(queued_round)
    .bind(group_id)
    .bind(queued_msg)
    .execute(&app.pool)
    .await
    .unwrap();

    // Stale expectedRunIds -> stale: true, round1 still running!
    let stale_stop = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/channels/{group_id}/round/stop"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "expectedRunIds": [new_uuid_v7()] }).to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(stale_stop.status(), StatusCode::OK);
    let sj = response_json(stale_stop).await;
    assert_eq!(sj["stale"], true);
    assert!(sj["stoppedRunIds"].as_array().unwrap().is_empty());

    let r1_still_running: String =
        sqlx::query_scalar("SELECT status FROM channel_rounds WHERE id = $1")
            .bind(round1)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(r1_still_running, "running");

    // Another root starts after the user clicked Stop All for run2.
    let concurrent = new_uuid_v7();
    let concurrent_run = new_uuid_v7();
    let concurrent_delivery = new_uuid_v7();
    sqlx::query("INSERT INTO channel_rounds (id, channel_id, trigger_message_id, round_index, status) VALUES ($1,$2,$3,3,'running')")
        .bind(concurrent).bind(group_id).bind(queued_msg).execute(&app.pool).await.unwrap();
    sqlx::query("INSERT INTO channel_deliveries (id, round_id, bot_id, ordinal, status, run_id) VALUES ($1,$2,$3,0,'processing',$4)")
        .bind(concurrent_delivery).bind(concurrent).bind(bot_a).bind(concurrent_run).execute(&app.pool).await.unwrap();
    sqlx::query("INSERT INTO runs (id, bot_id, channel_id, delivery_id, origin, status) VALUES ($1,$2,$3,$4,'group','running')")
        .bind(concurrent_run).bind(bot_a).bind(group_id).bind(concurrent_delivery).execute(&app.pool).await.unwrap();

    // Simulate computer transport failure during real round/stop -> returns retryable 503 round_stop_incomplete,
    // while DB fence + channel.round.stopped are committed; retry succeeds once computer recovers!
    app.computer
        .set_cancel_outcome(TurnCancelOutcome::TransportError("conn refused".to_owned()));

    let fail_stop = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/channels/{group_id}/round/stop"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "expectedRunIds": [run2] }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(fail_stop.status(), StatusCode::SERVICE_UNAVAILABLE);
    let fj = response_json(fail_stop).await;
    assert_eq!(fj["error"]["code"], "round_stop_incomplete");
    assert_eq!(fj["error"]["retryable"], true);

    let untouched: (String, String, String) = sqlx::query_as(
        "SELECT cr.status, d.status, r.status FROM channel_rounds cr JOIN channel_deliveries d ON d.round_id = cr.id JOIN runs r ON r.id = d.run_id WHERE cr.id = $1",
    ).bind(concurrent).fetch_one(&app.pool).await.unwrap();
    assert_eq!(
        untouched,
        ("running".into(), "processing".into(), "running".into())
    );
    assert!(
        !app.computer
            .calls()
            .iter()
            .any(|call| call.1 == concurrent_run)
    );

    // Queued follow-up round must still be `queued`
    let q_status: String = sqlx::query_scalar("SELECT status FROM channel_rounds WHERE id = $1")
        .bind(queued_round)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(q_status, "queued");

    // Computer recovers -> user retries Stop -> catches up via `channel.round.stopped` event!
    app.computer
        .set_cancel_outcome(TurnCancelOutcome::Cancelled);
    app.computer.clear_calls();
    let guarded_retry = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/channels/{group_id}/round/stop"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "expectedRunIds": [run2] }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(guarded_retry.status(), StatusCode::OK);
    assert_eq!(response_json(guarded_retry).await["stale"], true);
    let calls = app.computer.calls();
    assert!(calls.iter().any(|call| call.1 == run2));
    assert!(!calls.iter().any(|call| call.1 == concurrent_run));

    // An unguarded stop ends the remaining round. A second call replays recent stops.
    let unguarded = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/channels/{group_id}/round/stop"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(
        response_json(unguarded).await["stoppedRunIds"],
        json!([concurrent_run])
    );
    let retry_stop = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/channels/{group_id}/round/stop"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(retry_stop.status(), StatusCode::OK);
    let rj = response_json(retry_stop).await;
    assert!(
        rj["stoppedRunIds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == &json!(run2.to_string()))
    );

    // 3. Branch listing & branch stop + Bot stop
    let dm_id = new_uuid_v7();
    sqlx::query("INSERT INTO channels (id, kind, name) VALUES ($1, 'bot_dm', 'DM')")
        .bind(dm_id)
        .execute(&app.pool)
        .await
        .unwrap();
    let branch_scope = new_uuid_v7();
    let br_msg = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channel_messages (id, channel_id, sender_kind, content, metadata) VALUES ($1, $2, 'user', 'Branch Q', $3)",
    )
    .bind(br_msg)
    .bind(dm_id)
    .bind(json!({"branched": true, "questionScopeId": branch_scope.to_string(), "branchTitle": "Research"}))
    .execute(&app.pool)
    .await
    .unwrap();
    let br_run = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, user_message_id, channel_id, origin, status) VALUES ($1, $2, $3, $4, 'dm', 'running')",
    )
    .bind(br_run)
    .bind(bot_a)
    .bind(br_msg)
    .bind(dm_id)
    .execute(&app.pool)
    .await
    .unwrap();

    let list_br = app
        .send(
            Request::builder()
                .uri(format!("/api/v0/channels/{dm_id}/branches"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(list_br.status(), StatusCode::OK);
    assert_eq!(
        response_json(list_br).await["branches"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let stop_br = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/v0/channels/{dm_id}/branches/{branch_scope}/stop"
                ))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(stop_br.status(), StatusCode::OK);
    assert_eq!(response_json(stop_br).await["ok"], true);

    let bot_stop = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/bots/{bot_a}/stop"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bot_stop.status(), StatusCode::OK);
    assert_eq!(response_json(bot_stop).await["hadActiveRun"], false);

    // 4. P1-3 + P1-4: Undispatched follow-up turnCancel fails with 503 -> retry re-sends turnCancel,
    //    stops subagent that previously hit 503, AND settles group delivery advancing next member!
    let round_retry = new_uuid_v7();
    let msg_retry = new_uuid_v7();
    sqlx::query(
        "INSERT INTO channel_messages (id, channel_id, sender_kind, content) VALUES ($1, $2, 'user', 'Retry test')",
    )
    .bind(msg_retry)
    .bind(group_id)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO channel_rounds (id, channel_id, trigger_message_id, root_message_id, round_index, status, current_ordinal) VALUES ($1, $2, $3, $3, 3, 'running', 0)",
    )
    .bind(round_retry)
    .bind(group_id)
    .bind(msg_retry)
    .execute(&app.pool)
    .await
    .unwrap();

    let r_deliv1 = new_uuid_v7();
    let r_deliv2 = new_uuid_v7();
    let r_run1 = new_uuid_v7();
    let r_sub_run = new_uuid_v7();
    let r_sub_id = new_uuid_v7();

    sqlx::query(
        "INSERT INTO channel_deliveries (id, round_id, bot_id, ordinal, status, run_id) VALUES ($1, $3, $4, 0, 'processing', $5), ($2, $3, $6, 1, 'pending', NULL)",
    )
    .bind(r_deliv1)
    .bind(r_deliv2)
    .bind(round_retry)
    .bind(bot_a)
    .bind(r_run1)
    .bind(bot_b)
    .execute(&app.pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, delivery_id, origin, status) VALUES ($1, $2, $3, $4, 'group', 'running'), ($5, $2, $3, NULL, 'subagent', 'running')",
    )
    .bind(r_run1)
    .bind(bot_a)
    .bind(group_id)
    .bind(r_deliv1)
    .bind(r_sub_run)
    .execute(&app.pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO subagents (id, parent_bot_id, parent_run_id, current_run_id, launch_call_id, subagent_type, prompt, status) VALUES ($1, $2, $3, $4, 'call-1', 'research', 'check', 'running')",
    )
    .bind(r_sub_id)
    .bind(bot_a)
    .bind(r_run1)
    .bind(r_sub_run)
    .execute(&app.pool)
    .await
    .unwrap();

    // Script:
    // Attempt 1: initial cancel -> NotDispatched; follow-up cancel -> TransportError (returns 503!)
    // Attempt 2: retry run cancel -> Cancelled; subagent cancel -> TransportError (returns 503!)
    // Attempt 3: subagent retry cancel -> Cancelled (returns 200 & settles group delivery!)
    app.computer.clear_calls();
    app.computer.script_cancel_outcomes([
        TurnCancelOutcome::NotDispatched,
        TurnCancelOutcome::TransportError("followup blip".to_owned()),
        TurnCancelOutcome::Cancelled,
        TurnCancelOutcome::TransportError("subagent blip".to_owned()),
        TurnCancelOutcome::Cancelled,
    ]);

    let try1 = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/runs/{r_run1}/cancel"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(try1.status(), StatusCode::SERVICE_UNAVAILABLE);
    // The successor must already be runnable even if the client never retries.
    let ready: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM channel_deliveries d JOIN job_queue j
         ON j.payload->>'deliveryId' = d.id::text WHERE d.id = $1 AND d.status = 'queued'
         AND j.status = 'queued' AND j.payload->>'kind' = 'channel_round')",
    )
    .bind(r_deliv2)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert!(ready);

    let try2 = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/runs/{r_run1}/cancel"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(try2.status(), StatusCode::SERVICE_UNAVAILABLE);

    let try3 = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/runs/{r_run1}/cancel"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(try3.status(), StatusCode::OK);
    let calls = app.computer.calls();
    assert_eq!(
        calls.len(),
        5,
        "all 5 scripted turnCancel calls must have fired"
    );
    assert_eq!(
        calls[2].1, r_run1,
        "retry must re-send turnCancel for fenced run"
    );
    assert_eq!(
        calls[4].1, r_sub_run,
        "retry must re-send turnCancel for fenced subagent"
    );

    let rd2_status: String =
        sqlx::query_scalar("SELECT status FROM channel_deliveries WHERE id = $1")
            .bind(r_deliv2)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!(
        rd2_status, "queued",
        "group relay must advance to next member after 503 retry succeeds"
    );

    // 5. P1-4: POST /api/v0/bots/:id/stop with active run + subagent 503 retry
    let b_run = new_uuid_v7();
    let b_sub_run = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, origin, status) VALUES ($1, $2, 'chat', 'running'), ($3, $2, 'subagent', 'running')",
    )
    .bind(b_run)
    .bind(bot_a)
    .bind(b_sub_run)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO subagents (id, parent_bot_id, parent_run_id, current_run_id, launch_call_id, subagent_type, prompt, status) VALUES ($1, $2, $3, $4, 'call-bot-stop', 'worker', 'do', 'running')",
    )
    .bind(new_uuid_v7())
    .bind(bot_a)
    .bind(b_run)
    .bind(b_sub_run)
    .execute(&app.pool)
    .await
    .unwrap();

    app.computer.script_cancel_outcomes([
        TurnCancelOutcome::TransportError("bot run blip".to_owned()),
        TurnCancelOutcome::Cancelled,
        TurnCancelOutcome::Cancelled,
        TurnCancelOutcome::Cancelled,
    ]);
    let bs_fail = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/bots/{bot_a}/stop"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bs_fail.status(), StatusCode::SERVICE_UNAVAILABLE);

    let bs_ok = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/bots/{bot_a}/stop"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(bs_ok.status(), StatusCode::OK);

    // 6. P2-4: /api/internal/shell-completions updates existing running background shell item in place
    let sh_run = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, origin, status, background_work_pending) VALUES ($1, $2, 'chat', 'running', true)",
    )
    .bind(sh_run)
    .bind(bot_a)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO run_items (id, run_id, sequence, kind, status, payload) VALUES ($1, $2, 1, 'command', 'running', $3)",
    )
    .bind(new_uuid_v7())
    .bind(sh_run)
    .bind(json!({"shellId": "sh-bg-1", "command": "long-job", "background": true}))
    .execute(&app.pool)
    .await
    .unwrap();

    let comp_resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/shell-completions")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "runId": sh_run,
                        "botId": bot_a,
                        "shellId": "sh-bg-1",
                        "exitCode": 0,
                        "summary": "done",
                        "wakeBot": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(comp_resp.status(), StatusCode::OK);
    let item_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM run_items WHERE run_id = $1")
        .bind(sh_run)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(
        item_count, 1,
        "shell-completions must update existing running item in place"
    );
    let cancel_sh = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/v0/runs/{sh_run}/cancel"))
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(cancel_sh.status(), StatusCode::OK);
    assert_eq!(
        response_json(cancel_sh).await["backgroundWorkPending"],
        false,
        "backgroundWorkPending must be false once running shell item is updated to completed"
    );
}

#[tokio::test]
async fn shell_completions_defer_while_running_deduplicate_permanently_and_ignore_cancelled() {
    let app = TestApp::new_personal().await;
    let (bearer, _owner_id) = setup_bearer_and_owner(&app).await;

    let bot_resp = response_json(
        app.send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v0/bots")
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "name": "RevivalBot" }).to_string()))
                .unwrap(),
        )
        .await,
    )
    .await;
    let bot_id = Uuid::parse_str(bot_resp["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(bot_resp["dmChannelId"].as_str().unwrap()).unwrap();

    // 1. While originating run is still `running`, wake callback defers (202 deferred: true)
    let run_id = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, origin, status, channel_id, background_work_pending) VALUES ($1, $2, 'user', 'running', $3, true)",
    )
    .bind(run_id)
    .bind(bot_id)
    .bind(dm_id)
    .execute(&app.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO run_items (id, run_id, sequence, kind, status, payload) VALUES ($1, $2, 1, 'command', 'running', $3)",
    )
    .bind(new_uuid_v7())
    .bind(run_id)
    .bind(json!({"shellId": "sh-defer-1", "background": true}))
    .execute(&app.pool)
    .await
    .unwrap();

    let payload = json!({
        "runId": run_id,
        "botId": bot_id,
        "channelId": dm_id,
        "shellId": "sh-defer-1",
        "command": "sleep 2 && echo ok",
        "status": "completed",
        "exitCode": 0,
        "outputTail": "ok",
        "elapsedMs": 2000,
        "wakeBot": true
    });
    let defer_resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/shell-completions")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(defer_resp.status(), StatusCode::ACCEPTED);
    assert_eq!(response_json(defer_resp).await["deferred"], true);

    // 2. Once run completes, first callback enqueues exactly 1 wake; second callback is duplicate
    sqlx::query("UPDATE runs SET status = 'completed', completed_at = now() WHERE id = $1")
        .bind(run_id)
        .execute(&app.pool)
        .await
        .unwrap();

    let first_ok = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/shell-completions")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(first_ok.status(), StatusCode::OK);
    let first_body = response_json(first_ok).await;
    assert_eq!(first_body["enqueued"], true);
    assert_eq!(first_body["duplicate"], false);

    // Mark the wake job completed in DB, then retry the same completion -> MUST STILL be duplicate!
    sqlx::query("UPDATE job_queue SET status = 'completed' WHERE queue_name = 'bot-wake' AND payload->>'shellId' = 'sh-defer-1'")
        .execute(&app.pool)
        .await
        .unwrap();

    let second_dup = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/shell-completions")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(second_dup.status(), StatusCode::OK);
    let second_body = response_json(second_dup).await;
    assert_eq!(second_body["enqueued"], false);
    assert_eq!(second_body["duplicate"], true);

    let wake_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'shellId' = 'sh-defer-1'",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(wake_rows, 1);

    // 3. Cancelled run ignores completion callback with zero wake jobs
    let cancelled_run = new_uuid_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, origin, status, channel_id, background_work_pending) VALUES ($1, $2, 'user', 'cancelled', $3, true)",
    )
    .bind(cancelled_run)
    .bind(bot_id)
    .bind(dm_id)
    .execute(&app.pool)
    .await
    .unwrap();
    let ign_resp = app
        .send(
            Request::builder()
                .method(Method::POST)
                .uri("/api/internal/shell-completions")
                .header(header::AUTHORIZATION, "Bearer test-control-token-secret")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "runId": cancelled_run,
                        "botId": bot_id,
                        "channelId": dm_id,
                        "shellId": "sh-cancelled-1",
                        "status": "completed",
                        "exitCode": 0,
                        "outputTail": "late",
                        "wakeBot": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(ign_resp.status(), StatusCode::OK);
    let ign_body = response_json(ign_resp).await;
    assert_eq!(ign_body["ignored"], true);
    assert_eq!(ign_body["enqueued"], false);
}
