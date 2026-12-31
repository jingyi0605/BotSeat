//! Real PG17 integration tests for Spec 004.2 Phase 2:
//! - `UpdateRoutine` all 7 actions (`create`, `list`, `get`, `update` + legacy `routineId`,
//!   `pause`, `resume` recomputing future `next_run_at`, `delete`), Chinese-name non-empty slug,
//!   and rejection of one-time fixed ISO date with `CreateOutcome(scheduled_once)` guidance
//! - `ReadSkill` (managed `routines` without sandbox + saved skills) & `UpdateSkill` (`write`/`delete` + duplicate guard)
//! - `UpdateProfile`, `UpdateMemory` shorthand `type` mapping, `TodoWrite(merge)`
//! - `CreateOutcome(kind="scheduled_once")` bridging to `outcome_work_items` + reschedule/cancel invalidation
//! - `QueryOutcomes` / `ListOutcomes`, `ReadTranscript` (`session`, sibling bot, `before`/`next_before`), `ReadAgentActivity`

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use botseat_core::AuthMode;
use chrono::{Duration, Utc};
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

fn internal_tool_req(
    app: &TestApp,
    bot_id: &str,
    channel_id: Option<&str>,
    tool_name: &str,
    args: Value,
) -> Request<Body> {
    let mut payload = json!({
        "toolName": tool_name,
        "botId": bot_id,
        "runOrigin": "user",
        "arguments": args,
    });
    if let Some(cid) = channel_id {
        payload["channelId"] = json!(cid);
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
async fn update_routine_full_lifecycle_chinese_slug_and_scheduled_once_rejection() {
    let app = personal_app_no_auth().await;

    let bot_res = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({ "name": "雪兔" })))
            .await,
    )
    .await;
    let bot_id = bot_res["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_res["dmChannelId"].as_str().unwrap().to_owned();

    // 1. Create Chinese-named daily routine with explicit `CRON_TZ=Asia/Shanghai` prefix ->
    //    must succeed on first call, strip prefix into 5-field cron, pin timezone_mode="fixed",
    //    and compute `next_run_at` at 00:00 UTC (= 08:00 Asia/Shanghai)
    let create_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({
                "action": "create",
                "name": "每日新闻早报",
                "prompt": "每天早上8点抓取凤凰网、BBC和Hacker News要闻并整理推送",
                "schedule": "CRON_TZ=Asia/Shanghai 0 8 * * *"
            }),
        ))
        .await;
    assert_eq!(create_resp.status(), StatusCode::OK);
    let created = response_json(create_resp).await;
    assert_eq!(created["ok"], true);
    let routine_id = created["routine"]["id"].as_str().unwrap().to_owned();
    let slug = created["routine"]["slug"].as_str().unwrap().to_owned();
    assert!(
        !slug.is_empty(),
        "Chinese routine name must yield a non-empty fallback slug"
    );
    assert_eq!(created["routine"]["cron_expression"], "0 8 * * *");
    assert_eq!(created["routine"]["timezone_mode"], "fixed");
    assert_eq!(created["routine"]["timezone"], "Asia/Shanghai");
    assert_eq!(created["routine"]["enabled"], true);
    let next_run_str = created["routine"]["next_run_at"]
        .as_str()
        .expect("next_run_at must be present");
    let next_run_utc = chrono::DateTime::parse_from_rfc3339(next_run_str)
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(
        next_run_utc.format("%H:%M").to_string(),
        "00:00",
        "08:00 Asia/Shanghai must fire at 00:00 UTC, got {next_run_str}"
    );

    // 1b. Invalid IANA timezone in CRON_TZ prefix -> clean 400 error
    let bad_tz_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({
                "action": "create",
                "name": "非法时区测试",
                "prompt": "test",
                "schedule": "CRON_TZ=Mars/Olympus 0 8 * * *"
            }),
        ))
        .await;
    assert_eq!(bad_tz_resp.status(), StatusCode::BAD_REQUEST);

    // 2. Reject one-time fixed ISO date and guide CreateOutcome(scheduled_once)
    let one_time_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({
                "action": "create",
                "name": "明天开会提醒",
                "prompt": "提醒开会",
                "schedule": "2026-12-25T15:00:00Z"
            }),
        ))
        .await;
    assert_eq!(one_time_resp.status(), StatusCode::BAD_REQUEST);
    let one_time_body = response_json(one_time_resp).await;
    assert!(
        one_time_body.to_string().contains("scheduled_once"),
        "One-time fixed date must guide caller to scheduled_once: {one_time_body}"
    );

    // 3. List routines in same turn -> returns authoritative list containing the new routine
    let list_body = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({ "action": "list" }),
        ))
        .await,
    )
    .await;
    assert_eq!(list_body["count"], 1);
    assert_eq!(list_body["routines"][0]["id"], routine_id);

    // 4. Get by slug
    let get_body = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({ "action": "get", "id": slug }),
        ))
        .await,
    )
    .await;
    assert_eq!(get_body["routine"]["name"], "每日新闻早报");

    // 5. Legacy shape (omitting `action`, passing `routineId`) defaults to `update`
    let legacy_update = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({
                "routineId": routine_id,
                "name": "每日国际早报",
                "schedule": "30 8 * * *"
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(legacy_update["routine"]["name"], "每日国际早报");
    assert_eq!(legacy_update["routine"]["cron_expression"], "30 8 * * *");

    // 6. Pause, push `next_run_at` into the past, then resume -> must recompute future `next_run_at`
    let paused = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({ "action": "pause", "id": routine_id }),
        ))
        .await,
    )
    .await;
    assert_eq!(paused["routine"]["enabled"], false);

    let rid_uuid = Uuid::parse_str(&routine_id).unwrap();
    let past_ts = Utc::now() - Duration::hours(24);
    sqlx::query("UPDATE routines SET next_run_at = $2 WHERE id = $1")
        .bind(rid_uuid)
        .bind(past_ts)
        .execute(&app.state.pool)
        .await
        .unwrap();

    let resumed = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({ "action": "resume", "id": routine_id }),
        ))
        .await,
    )
    .await;
    assert_eq!(resumed["routine"]["enabled"], true);
    let recomputed_next =
        chrono::DateTime::parse_from_rfc3339(resumed["routine"]["next_run_at"].as_str().unwrap())
            .unwrap()
            .with_timezone(&Utc);
    assert!(
        recomputed_next > Utc::now(),
        "Resuming a paused routine must skip missed past slots and compute a future next_run_at"
    );

    // 6b. Run / trigger immediately enqueues an automation job without altering next_run_at
    let run_now = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({ "action": "run", "id": routine_id }),
        ))
        .await,
    )
    .await;
    assert_eq!(run_now["ok"], true);
    assert_eq!(run_now["execution"]["kind"], "test");
    assert_eq!(run_now["execution"]["status"], "queued");
    let exec_id = Uuid::parse_str(run_now["execution"]["id"].as_str().unwrap()).unwrap();
    let queued_auto_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM job_queue WHERE queue_name = 'automation' AND status = 'queued' AND payload->>'executionId' = $1",
    )
    .bind(exec_id.to_string())
    .fetch_one(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(queued_auto_jobs, 1);
    let next_after_run: chrono::DateTime<Utc> =
        sqlx::query_scalar("SELECT next_run_at FROM routines WHERE id = $1")
            .bind(rid_uuid)
            .fetch_one(&app.state.pool)
            .await
            .unwrap();
    assert_eq!(
        next_after_run.timestamp(),
        recomputed_next.timestamp(),
        "Immediate UpdateRoutine(run) must not alter recurring next_run_at"
    );

    let trigger_alias = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({ "action": "trigger", "id": slug }),
        ))
        .await,
    )
    .await;
    assert_eq!(trigger_alias["ok"], true);
    assert_eq!(trigger_alias["execution"]["status"], "queued");

    // 7. Delete
    let deleted = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({ "action": "delete", "id": routine_id }),
        ))
        .await,
    )
    .await;
    assert_eq!(deleted["ok"], true);

    let after_del = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({ "action": "list" }),
        ))
        .await,
    )
    .await;
    assert_eq!(after_del["count"], 0);
}

#[tokio::test]
async fn read_update_skill_memory_todo_outcome_scheduled_once_and_transcript_tools() {
    let app = personal_app_no_auth().await;

    let bot1 = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({ "name": "Alpha" })))
            .await,
    )
    .await;
    let bot1_id = bot1["bot"]["id"].as_str().unwrap().to_owned();
    let dm1_id = bot1["dmChannelId"].as_str().unwrap().to_owned();

    let bot2 = response_json(
        app.send(json_req("POST", "/api/v0/bots", json!({ "name": "Beta" })))
            .await,
    )
    .await;
    let bot2_id = bot2["bot"]["id"].as_str().unwrap().to_owned();
    let dm2_id = bot2["dmChannelId"].as_str().unwrap().to_owned();

    // 1. ReadSkill works without sandbox for managed `routines` skill
    let read_managed = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "ReadSkill",
            json!({ "slug": "routines" }),
        ))
        .await,
    )
    .await;
    assert_eq!(read_managed["skill"]["scope"], "managed");
    assert_eq!(read_managed["skill"]["readOnly"], true);
    assert!(
        read_managed["skill"]["body"]
            .as_str()
            .unwrap()
            .contains("scheduled_once")
    );

    // 2. UpdateSkill write, duplicate name refusal, rewrite by id, delete, managed protection
    let created_skill = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "UpdateSkill",
            json!({
                "action": "write",
                "name": "每日新闻早报",
                "description": "整理早报",
                "body": "# 步骤\n1. 抓取首页"
            }),
        ))
        .await,
    )
    .await;
    let skill_id = created_skill["skill"]["id"].as_str().unwrap().to_owned();

    let dup_resp = app
        .send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "UpdateSkill",
            json!({
                "action": "write",
                "name": "每日新闻早报",
                "body": "重复技能"
            }),
        ))
        .await;
    assert_eq!(dup_resp.status(), StatusCode::CONFLICT);

    let updated_skill = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "UpdateSkill",
            json!({
                "action": "write",
                "id": skill_id,
                "body": "# 步骤\n1. 抓取首页\n2. 整理表格"
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(updated_skill["updated"], true);

    let read_saved = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "ReadSkill",
            json!({ "id": skill_id }),
        ))
        .await,
    )
    .await;
    assert!(
        read_saved["skill"]["body"]
            .as_str()
            .unwrap()
            .contains("整理表格")
    );

    let managed_edit_resp = app
        .send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "UpdateSkill",
            json!({ "action": "delete", "id": "routines" }),
        ))
        .await;
    assert_eq!(managed_edit_resp.status(), StatusCode::FORBIDDEN);

    let del_skill = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "UpdateSkill",
            json!({ "action": "delete", "id": skill_id }),
        ))
        .await,
    )
    .await;
    assert_eq!(del_skill["ok"], true);

    // 3. UpdateMemory shorthand `type: shared_profile` mapping & TodoWrite(merge)
    let mem_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "UpdateMemory",
            json!({
                "action": "write",
                "type": "shared_profile",
                "fact": "Owner prefers UTC+8 morning digests",
                "reason": "User stated preference"
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(mem_res["ok"], true);

    let _ = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "TodoWrite",
            json!({
                "todos": [
                    { "id": "t1", "content": "Fetch news", "status": "pending" },
                    { "id": "t2", "content": "Draft summary", "status": "pending" }
                ]
            }),
        ))
        .await,
    )
    .await;
    let merged_todos = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "TodoWrite",
            json!({
                "merge": true,
                "todos": [
                    { "id": "t1", "content": "Fetch news", "status": "completed" }
                ]
            }),
        ))
        .await,
    )
    .await;
    let todo_arr = merged_todos["todos"].as_array().unwrap();
    assert_eq!(todo_arr.len(), 2);
    assert_eq!(todo_arr[0]["status"], "completed");
    assert_eq!(todo_arr[1]["id"], "t2");

    // 4. CreateOutcome(scheduled_once) creates executable `outcome_work_items`, reschedule invalidates old slot
    let sched_1 = Utc::now() + Duration::hours(2);
    let created_out = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "CreateOutcome",
            json!({
                "kind": "scheduled_once",
                "title": "明天下午3点提醒开会",
                "description": "提醒主人参加产品评审会",
                "scheduledAt": sched_1.to_rfc3339()
            }),
        ))
        .await,
    )
    .await;
    let outcome_id = Uuid::parse_str(created_out["outcome"]["id"].as_str().unwrap()).unwrap();

    let queued_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM outcome_work_items WHERE outcome_id = $1 AND status = 'queued' AND scheduled_at IS NOT NULL",
    )
    .bind(outcome_id)
    .fetch_one(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(
        queued_count, 1,
        "scheduled_once must create 1 queued outcome_work_items row"
    );

    // Reschedule -> old work item cancelled, 1 new queued work item at new time
    let sched_2 = Utc::now() + Duration::hours(4);
    let _ = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "UpdateOutcome",
            json!({
                "outcomeId": outcome_id.to_string(),
                "scheduledAt": sched_2.to_rfc3339()
            }),
        ))
        .await,
    )
    .await;
    let wi_rows = sqlx::query(
        "SELECT status, scheduled_at FROM outcome_work_items WHERE outcome_id = $1 ORDER BY ordinal ASC",
    )
    .bind(outcome_id)
    .fetch_all(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(wi_rows.len(), 2);
    assert_eq!(
        wi_rows[0].try_get::<String, _>("status").unwrap(),
        "cancelled"
    );
    assert_eq!(wi_rows[1].try_get::<String, _>("status").unwrap(), "queued");

    // Cancel -> no queued work items remain
    let _ = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "UpdateOutcome",
            json!({
                "outcomeId": outcome_id.to_string(),
                "status": "cancelled"
            }),
        ))
        .await,
    )
    .await;
    let remaining_queued: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM outcome_work_items WHERE outcome_id = $1 AND status = 'queued'",
    )
    .bind(outcome_id)
    .fetch_one(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(
        remaining_queued, 0,
        "Cancelling scheduled_once must leave zero queued slots"
    );

    // QueryOutcomes finds the outcome
    let queried = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "QueryOutcomes",
            json!({ "kinds": ["scheduled_once"], "search": "开会" }),
        ))
        .await,
    )
    .await;
    assert_eq!(queried["count"], 1);

    // 5. ReadTranscript & ReadAgentActivity across sibling bot DM
    let _ = app
        .send(json_req(
            "POST",
            &format!("/api/v0/channels/{dm2_id}/messages"),
            json!({ "content": "Beta sibling update message" }),
        ))
        .await;
    let transcript = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "ReadTranscript",
            json!({ "in": bot2_id, "limit": 10 }),
        ))
        .await,
    )
    .await;
    assert!(transcript["rows"].as_array().unwrap().iter().any(|r| {
        r["content"]
            .as_str()
            .unwrap_or("")
            .contains("Beta sibling update")
    }));

    let activity = response_json(
        app.send(internal_tool_req(
            &app,
            &bot1_id,
            Some(&dm1_id),
            "ReadAgentActivity",
            json!({ "limit": 5 }),
        ))
        .await,
    )
    .await;
    assert!(
        activity["bots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["botId"].as_str() == Some(bot2_id.as_str()))
    );
}

#[tokio::test]
async fn plugin_and_mcp_management_internal_tools_work_end_to_end() {
    let app = personal_app_no_auth().await;
    let bot_resp = response_json(
        app.send(json_req(
            "POST",
            "/api/bots",
            json!({ "name": "PluginManagerBot" }),
        ))
        .await,
    )
    .await;
    let bot_id = bot_resp["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_resp["dmChannelId"].as_str().unwrap().to_owned();

    // 1. SearchPlugins hits embedded offline catalog (Pipedream / Composio)
    let search_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "SearchPlugins",
            json!({ "query": "slack" }),
        ))
        .await,
    )
    .await;
    assert_eq!(search_res["ok"], true);
    assert!(search_res["total"].as_u64().unwrap_or(0) >= 1);

    // 2. AddMcpServer (remote HTTP) + GetPlugin + GetMcpServerStatus
    let add_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "AddMcpServer",
            json!({
                "name": "linear-custom",
                "url": "https://mcp.linear.app/sse",
                "headers": { "Authorization": "Bearer test-token" }
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(add_res["ok"], true);
    assert_eq!(add_res["server_id"], "mcp:linear-custom");
    assert_eq!(add_res["status"], "ready");

    let get_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "GetPlugin",
            json!({ "plugin_id": "mcp:linear-custom" }),
        ))
        .await,
    )
    .await;
    assert_eq!(get_res["installed"], true);

    let status_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "GetMcpServerStatus",
            json!({ "server_id": "mcp:linear-custom" }),
        ))
        .await,
    )
    .await;
    assert_eq!(status_res["total"], 1);
    assert_eq!(status_res["servers"][0]["status"], "ready");

    // 3. AuthenticateMcpServer(force_reauth=true) transitions to needsAuth
    let auth_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "AuthenticateMcpServer",
            json!({
                "server_id": "mcp:linear-custom",
                "account_label": "default",
                "force_reauth": true
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(auth_res["status"], "needsAuth");

    // 4. RestartMcpServers + InstallPlugin + UninstallPlugin
    let restart_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "RestartMcpServers",
            json!({}),
        ))
        .await,
    )
    .await;
    assert!(restart_res["restartedCount"].as_u64().unwrap_or(0) >= 1);

    let install_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "InstallPlugin",
            json!({ "plugin_id": "pipedream:slack", "values": { "API_KEY": "secret" } }),
        ))
        .await,
    )
    .await;
    assert_eq!(install_res["status"], "installed");

    let uninstall_res = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UninstallPlugin",
            json!({ "plugin_id": "pipedream:slack" }),
        ))
        .await,
    )
    .await;
    assert_eq!(uninstall_res["uninstalled"], true);
}

#[tokio::test]
async fn round1_remediation_server_route_parity_memory_shared_forget_and_transcript_pagination() {
    let app = personal_app_no_auth().await;
    let bot_resp = response_json(
        app.send(json_req(
            "POST",
            "/api/bots",
            json!({ "name": "ParityBot" }),
        ))
        .await,
    )
    .await;
    let bot_id = bot_resp["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_resp["dmChannelId"].as_str().unwrap().to_owned();

    // 1. Server-route Parity: EVERY non-sandbox/non-loop tool in IMPLEMENTED_BUILTIN_TOOLS MUST
    //    have a real server handler in `POST /api/internal/tools/call` (never 404 `tool_not_found`).
    let worker_only: std::collections::BTreeSet<&str> = [
        "FindTools",
        "CallTool",
        "WebSearch",
        "WebFetch",
        "Shell",
        "AwaitShell",
        "ReadFile",
        "WriteFile",
        "ListDir",
        "Screenshot",
        "Computer",
    ]
    .into_iter()
    .collect();
    for &tool in botseat_core::tool_contracts::IMPLEMENTED_BUILTIN_TOOLS {
        if worker_only.contains(tool) || tool.starts_with("browser_") {
            continue;
        }
        let resp = app
            .send(internal_tool_req(
                &app,
                &bot_id,
                Some(&dm_id),
                tool,
                json!({}),
            ))
            .await;
        let status = resp.status();
        let body = response_json(resp).await;
        let err_code = body
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("");
        assert!(
            !(status == StatusCode::NOT_FOUND && err_code == "tool_not_found"),
            "IMPLEMENTED_BUILTIN_TOOLS entry '{tool}' has NO server route (404 tool_not_found)!"
        );
        assert!(
            !(status == StatusCode::NOT_IMPLEMENTED && err_code == "not_implemented"),
            "IMPLEMENTED_BUILTIN_TOOLS entry '{tool}' still hits a 501 not_implemented stub!"
        );
    }

    // 2. UpdateMemory(type="shared_journal") stores scope=user + tier=log, and
    //    UpdateMemory(forget, scope="user") physically erases it and bumps context_sessions epoch.
    let add_shared = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateMemory",
            json!({
                "action": "write",
                "type": "shared_journal",
                "fact": "Shared journal secret fact XYZ_777"
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(add_shared["ok"], true);
    assert_eq!(add_shared["memory"]["scope"], "user");
    assert_eq!(add_shared["memory"]["tier"], "log");
    let shared_logical_id = add_shared["memory"]["logical_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Seed a context_session for bot so we can verify forget_user_memory_fact invalidates it
    let chat_repo = botseat_db::Spec005ChatRepo::new(app.state.pool.clone());
    let bot_uuid = Uuid::parse_str(&bot_id).unwrap();
    let sess_before = chat_repo
        .get_or_create_context_session(bot_uuid, "channel", &dm_id)
        .await
        .unwrap();

    let forget_shared = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateMemory",
            json!({
                "action": "forget",
                "type": "shared_journal",
                "id": shared_logical_id
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(
        forget_shared["erasedLogicalId"].as_str(),
        Some(shared_logical_id.as_str())
    );
    let sess_after = chat_repo
        .get_or_create_context_session(bot_uuid, "channel", &dm_id)
        .await
        .unwrap();
    assert_eq!(
        sess_after.compaction_epoch,
        sess_before.compaction_epoch + 1
    );

    // 3. ReadTranscript pagination across 5 messages with limit=2 loses ZERO messages!
    let dm_uuid = Uuid::parse_str(&dm_id).unwrap();
    for i in 1..=5 {
        let _ = chat_repo
            .send_user_message_atomic(dm_uuid, &format!("msg-{i}"), None, None, None)
            .await
            .unwrap();
    }
    let mut collected: Vec<String> = Vec::new();
    let mut cursor: Option<i64> = None;
    for _ in 0..5 {
        let mut args = json!({ "in": "session", "limit": 2 });
        if let Some(c) = cursor {
            args["before"] = json!(c);
        }
        let page = response_json(
            app.send(internal_tool_req(
                &app,
                &bot_id,
                Some(&dm_id),
                "ReadTranscript",
                args,
            ))
            .await,
        )
        .await;
        let rows = page["rows"].as_array().unwrap();
        let mut page_texts: Vec<String> = rows
            .iter()
            .filter_map(|r| r["content"].as_str().map(str::to_owned))
            .collect();
        page_texts.extend(collected);
        collected = page_texts;
        cursor = page["next_before"].as_i64();
        if cursor.is_none() {
            break;
        }
    }
    let msg_items: Vec<String> = collected
        .into_iter()
        .filter(|s| s.starts_with("msg-"))
        .collect();
    assert_eq!(
        msg_items,
        vec!["msg-1", "msg-2", "msg-3", "msg-4", "msg-5"],
        "ReadTranscript pagination must return every message exactly once in order"
    );
}

#[tokio::test]
async fn patch_global_time_zone_recalculates_user_mode_routines_and_emits_sync_events() {
    let app = personal_app_no_auth().await;
    let bot_resp = response_json(
        app.send(json_req(
            "POST",
            "/api/bots",
            json!({ "name": "TzSyncBot" }),
        ))
        .await,
    )
    .await;
    let bot_id = bot_resp["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_resp["dmChannelId"].as_str().unwrap().to_owned();

    // 1. Under default UTC, create one `user`-mode routine (08:00 UTC) and one `fixed`-mode routine (CRON_TZ=America/New_York)
    let user_routine_resp = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({
                "action": "create",
                "name": "跟随用户时区早报",
                "prompt": "Send morning briefing",
                "schedule": "0 8 * * *"
            }),
        ))
        .await,
    )
    .await;
    let user_routine_id = user_routine_resp["routine"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(user_routine_resp["routine"]["timezone_mode"], "user");
    assert_eq!(user_routine_resp["routine"]["timezone"], "UTC");
    let before_user_next = chrono::DateTime::parse_from_rfc3339(
        user_routine_resp["routine"]["next_run_at"]
            .as_str()
            .unwrap(),
    )
    .unwrap()
    .with_timezone(&Utc);
    assert_eq!(before_user_next.format("%H:%M").to_string(), "08:00");

    let fixed_routine_resp = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateRoutine",
            json!({
                "action": "create",
                "name": "固定纽约开盘提醒",
                "prompt": "US market open",
                "schedule": "CRON_TZ=America/New_York 30 9 * * *"
            }),
        ))
        .await,
    )
    .await;
    let fixed_routine_id = fixed_routine_resp["routine"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let before_fixed_next = fixed_routine_resp["routine"]["next_run_at"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2. Patch global time zone to Asia/Shanghai -> must recalculate ONLY `user`-mode routine
    //    and emit `settings.time_zone.updated` + `routine.updated`
    let tz_resp = app
        .send(json_req(
            "PATCH",
            "/api/v0/time-zone",
            json!({ "overrideTimeZone": "Asia/Shanghai" }),
        ))
        .await;
    assert_eq!(tz_resp.status(), StatusCode::OK);
    let tz_body = response_json(tz_resp).await;
    assert_eq!(tz_body["timeZone"], "Asia/Shanghai");

    let r_repo = botseat_db::Spec005RoutineRepo::new(app.state.pool.clone());
    let updated_user = r_repo
        .get_routine(Uuid::parse_str(&user_routine_id).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated_user.timezone.as_deref(), Some("Asia/Shanghai"));
    let after_user_next = updated_user.next_run_at.expect("next_run_at must exist");
    assert_eq!(
        after_user_next.format("%H:%M").to_string(),
        "00:00",
        "08:00 Asia/Shanghai must recalculate to 00:00 UTC, got {after_user_next}"
    );

    let unchanged_fixed = r_repo
        .get_routine(Uuid::parse_str(&fixed_routine_id).unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        unchanged_fixed.timezone.as_deref(),
        Some("America/New_York")
    );
    assert_eq!(
        unchanged_fixed.next_run_at.unwrap().to_rfc3339(),
        chrono::DateTime::parse_from_rfc3339(&before_fixed_next)
            .unwrap()
            .with_timezone(&Utc)
            .to_rfc3339()
    );

    // 3. Verify commit-ordered events emitted and exposed over `/api/v0/events/poll` for other online clients
    let tz_event: Option<(String, Value)> = sqlx::query_as(
        "SELECT topic, payload FROM events WHERE topic = 'settings.time_zone.updated' ORDER BY sequence DESC LIMIT 1",
    )
    .fetch_optional(&app.state.pool)
    .await
    .unwrap();
    let (_, tz_payload) = tz_event.expect("settings.time_zone.updated event must be emitted");
    assert_eq!(tz_payload["timeZone"], "Asia/Shanghai");
    assert_eq!(tz_payload["recalculatedRoutineCount"], 1);

    let routine_event: Option<(String, Value)> = sqlx::query_as(
        "SELECT topic, payload FROM events WHERE topic = 'routine.updated' AND entity_id = $1 ORDER BY sequence DESC LIMIT 1",
    )
    .bind(&user_routine_id)
    .fetch_optional(&app.state.pool)
    .await
    .unwrap();
    let (_, r_payload) =
        routine_event.expect("routine.updated event must be emitted for recalculated routine");
    assert_eq!(r_payload["reason"], "user_time_zone_changed");
    assert_eq!(r_payload["timezone"], "Asia/Shanghai");

    let poll_req = Request::builder()
        .method("GET")
        .uri("/api/v0/events/poll?after=0&waitMs=0")
        .body(Body::empty())
        .unwrap();
    let poll_body = response_json(app.send(poll_req).await).await;
    let polled_events = poll_body["events"].as_array().unwrap();
    assert!(
        polled_events.iter().any(|e| {
            e["topic"] == "settings.time_zone.updated"
                && e["payload"]["timeZone"] == "Asia/Shanghai"
        }),
        "public /api/v0/events/poll must deliver settings.time_zone.updated to online clients"
    );
    assert!(
        polled_events.iter().any(|e| {
            e["topic"] == "routine.updated"
                && e["entityId"] == user_routine_id
                && e["payload"]["reason"] == "user_time_zone_changed"
        }),
        "public /api/v0/events/poll must deliver routine.updated for recalculated routine"
    );
}

#[tokio::test]
async fn outcome_notes_are_readable_searchable_and_bidirectional_with_library() {
    let app = personal_app_no_auth().await;
    let bot_resp = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "NoteBot" }),
        ))
        .await,
    )
    .await;
    let bot_id = bot_resp["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_resp["dmChannelId"].as_str().unwrap().to_owned();

    // 1. App creates a note via `POST /api/v0/outcomes` (`summary` is NULL, body is in `metadata.description`)
    let app_note = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/outcomes",
            json!({
                "kind": "note",
                "title": "季度复盘草稿",
                "description": "## 核心要点\n- 签字栏需要复查\n- 交付清单按周归档",
                "tags": ["复盘", "交付"],
                "clientRequestId": "app-note-create-1"
            }),
        ))
        .await,
    )
    .await;
    let app_note_id = app_note["id"].as_str().unwrap().to_owned();

    // Bot calls QueryOutcomes(kinds=["note"]) and reads full Markdown description, tags, and libraryEntryId
    let listed = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "QueryOutcomes",
            json!({ "kinds": ["note"], "limit": 20 }),
        ))
        .await,
    )
    .await;
    assert_eq!(
        listed["count"], 1,
        "bot must see App-created note: {listed}"
    );
    let item = &listed["outcomes"][0];
    assert_eq!(item["id"], app_note_id);
    assert_eq!(
        item["description"], "## 核心要点\n- 签字栏需要复查\n- 交付清单按周归档",
        "unexpected item payload: {item}"
    );
    assert_eq!(item["tags"], json!(["复盘", "交付"]));
    assert!(
        item["libraryEntryId"].as_str().is_some(),
        "note must include linked libraryEntryId: {item}"
    );

    // Search by body text (`metadata.description`) and filter by `tags`
    let by_body = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "QueryOutcomes",
            json!({ "kinds": ["note"], "search": "签字栏" }),
        ))
        .await,
    )
    .await;
    assert_eq!(by_body["count"], 1);

    let by_tag = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "QueryOutcomes",
            json!({ "kinds": ["note"], "tags": ["交付"] }),
        ))
        .await,
    )
    .await;
    assert_eq!(by_tag["count"], 1);

    // 2. Bot creates a note via `CreateOutcome` -> immediately visible in App Notes (`GET /api/v0/library/entries?scope=notes`)
    let bot_note = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "CreateOutcome",
            json!({
                "kind": "note",
                "title": "机器人巡检笔记",
                "description": "巡检结论：服务正常，无告警。",
                "tags": ["巡检"]
            }),
        ))
        .await,
    )
    .await;
    let bot_note_id = bot_note["outcome"]["id"].as_str().unwrap().to_owned();

    let lib_notes = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri("/api/v0/library/entries?scope=notes&limit=50")
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let lib_items = lib_notes["items"].as_array().unwrap();
    assert_eq!(
        lib_items.len(),
        2,
        "App Notes must show both App-created and Bot-created notes: {lib_notes}"
    );
    assert!(
        lib_items.iter().any(|e| e["title"] == "机器人巡检笔记"),
        "Bot-created note missing from library_entries: {lib_notes}"
    );

    // 3. Bot updates note title, body, tags, then archives & restores -> synced to library_entries
    let _ = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateOutcome",
            json!({
                "outcomeId": bot_note_id,
                "title": "机器人巡检笔记（已修订）",
                "description": "补充磁盘使用率 42%",
                "tags": ["巡检", "磁盘"]
            }),
        ))
        .await,
    )
    .await;

    let lib_after_edit = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri("/api/v0/library/entries?scope=notes&limit=50")
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let edited_entry = lib_after_edit["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["title"] == "机器人巡检笔记（已修订）")
        .expect("updated bot note must sync title to library_entries");
    assert_eq!(edited_entry["tags"], json!(["巡检", "磁盘"]));
    assert!(
        edited_entry["searchSnippet"]
            .as_str()
            .unwrap_or("")
            .contains("42%")
    );

    // Archive hides note from default QueryOutcomes & App Notes, while statuses=["archived"] finds it
    let _ = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateOutcome",
            json!({
                "outcomeId": bot_note_id,
                "status": "archived"
            }),
        ))
        .await,
    )
    .await;

    let active_after_archive = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "QueryOutcomes",
            json!({ "kinds": ["note"] }),
        ))
        .await,
    )
    .await;
    assert_eq!(active_after_archive["count"], 1);

    let archived_lookup = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "QueryOutcomes",
            json!({ "kinds": ["note"], "statuses": ["archived"] }),
        ))
        .await,
    )
    .await;
    assert_eq!(archived_lookup["count"], 1);
    assert_eq!(archived_lookup["outcomes"][0]["id"], bot_note_id);

    // Restore back to active, then convert note -> todo retires its library note projection
    let _ = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateOutcome",
            json!({
                "outcomeId": bot_note_id,
                "status": "active"
            }),
        ))
        .await,
    )
    .await;
    let _ = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "UpdateOutcome",
            json!({
                "outcomeId": bot_note_id,
                "targetKind": "todo",
                "status": "open"
            }),
        ))
        .await,
    )
    .await;

    let notes_after_convert = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "QueryOutcomes",
            json!({ "kinds": ["note"] }),
        ))
        .await,
    )
    .await;
    assert_eq!(notes_after_convert["count"], 1);
    assert_eq!(notes_after_convert["outcomes"][0]["id"], app_note_id);

    // 4. Legacy pre-7fb6550 converted outcome that still has an active library note card
    //    must ALSO be visible to `QueryOutcomes(kinds=["note"])` to stay 1:1 with App Notes.
    sqlx::query("UPDATE library_entries SET trashed_at = NULL WHERE dedupe_key = $1")
        .bind(format!("note:{bot_note_id}"))
        .execute(&app.state.pool)
        .await
        .unwrap();

    let with_legacy_note_card = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            "QueryOutcomes",
            json!({ "kinds": ["note"] }),
        ))
        .await,
    )
    .await;
    assert_eq!(
        with_legacy_note_card["count"], 2,
        "QueryOutcomes(kinds=note) must include legacy active note cards visible in App Notes: {with_legacy_note_card}"
    );
    let legacy_row = with_legacy_note_card["outcomes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["id"] == bot_note_id)
        .expect("legacy active note card must appear in QueryOutcomes(kinds=note)");
    assert_eq!(legacy_row["kind"], "todo");
    assert!(legacy_row["libraryEntryId"].as_str().is_some());
    assert_eq!(legacy_row["description"], "补充磁盘使用率 42%");
}
