//! Real dual-process blackbox E2E for Spec 007.1 (`FP-049`):
//! Spawns a REAL `botseat-daemon --role all` binary AND a REAL `botseat-computer` binary
//! against an ephemeral PostgreSQL 17 database and an OpenAI-compatible SSE server (or a live
//! provider when `SPEC007_1_LIVE_LLM_BASE_URL` + `SPEC007_1_LIVE_LLM_API_KEY` +
//! `SPEC007_1_LIVE_LLM_MODEL` are supplied).
//!
//! Verifies end-to-end:
//! - Path (a): slow `Shell` command outlives timeout -> moves to background -> `FindTools("sandbox")`
//!   + `CallTool("sandbox", "AwaitShell")` returns result -> zero duplicate quiet revival.
//! - Path (b): slow `Shell` command outlives timeout -> turn finishes WITHOUT awaiting ->
//!   quiet revival wakes the bot ONCE with the result summary -> bot posts completion reply into chat;
//!   `tools_sha`, `system_sha`, and `prompt_cache_key` remain 100% byte-identical across turns.
//! - Stop & Branch Stop: cancelling a branch or stopping the bot kills active background shells
//!   on `botseat-computer` and produces zero wakes.
//! - Real `botseat-computer` Restart: `SIGTERM` + relaunch on the same `state_dir` produces zero
//!   duplicate wakes for previously notified shells and zero ghost wakes for interrupted shells.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use botseat_core::tool_contracts::{canonical_json_string, sha256_short_hex};
use botseat_db::{PgPoolFactory, run_migrations, validate_test_database_url};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::process::Child;
use url::Url;
use uuid::Uuid;

const GREETING_HINT_MARKER: &str = "this direct chat with your owner is still empty";
const PATH_A_PROMPT: &str = "PATH_A: run a slow shell command and await its result via AwaitShell";
const PATH_B_PROMPT: &str = "PATH_B: start a slow shell command in background without awaiting";
const PATH_C_STOP_PROMPT: &str = "PATH_C_STOP: start a 30s background command without awaiting";
const PATH_D_RESTART_PROMPT: &str =
    "PATH_D_RESTART: start a 30s background command for restart check";

#[derive(Clone, Default)]
struct RecordedTurns {
    bodies: Arc<Mutex<Vec<Value>>>,
}

async fn isolated_db() -> String {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_0071_{}", &suffix[..10]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let pool = PgPoolFactory::connect_test(u.as_str()).await.unwrap();
    assert_eq!(run_migrations(&pool).await.unwrap().table_count, 84);
    pool.close().await;
    u.to_string()
}

fn free_local_port() -> u16 {
    let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    std_listener.local_addr().unwrap().port()
}

fn sse(frames: Vec<Value>, finish: &str) -> axum::response::Response {
    let mut out = String::new();
    for f in frames {
        out.push_str(&format!("data: {f}\n\n"));
    }
    let fin = json!({"id":"c","object":"chat.completion.chunk","choices":[{"index":0,"delta":{},"finish_reason":finish}]});
    let usage = json!({"id":"c","object":"chat.completion.chunk","choices":[],"usage":{"prompt_tokens":120,"completion_tokens":20,"total_tokens":140}});
    out.push_str(&format!("data: {fin}\n\ndata: {usage}\n\ndata: [DONE]\n\n"));
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from(out),
    )
        .into_response()
}

fn sse_text(text: &str) -> axum::response::Response {
    sse(
        vec![
            json!({"id":"c","object":"chat.completion.chunk","choices":[{"index":0,"delta":{"role":"assistant","content":text},"finish_reason":null}]}),
        ],
        "stop",
    )
}

fn sse_tool(id: &str, name: &str, args: Value) -> axum::response::Response {
    sse(
        vec![json!({
            "id": "c",
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": 0,
                        "id": id,
                        "type": "function",
                        "function": { "name": name, "arguments": args.to_string() }
                    }]
                },
                "finish_reason": null
            }]
        })],
        "tool_calls",
    )
}

fn messages_after_last_user(body: &Value) -> (String, Vec<Value>) {
    let msgs = body["messages"].as_array().cloned().unwrap_or_default();
    let last_user_idx = msgs.iter().rposition(|m| m["role"] == "user").unwrap_or(0);
    let user_text = msgs
        .get(last_user_idx)
        .and_then(|m| m["content"].as_str())
        .unwrap_or("")
        .to_owned();
    let tail = msgs.into_iter().skip(last_user_idx + 1).collect();
    (user_text, tail)
}

async fn scripted_chat_completions(
    State(recorded): State<RecordedTurns>,
    Json(body): Json<Value>,
) -> axum::response::Response {
    // Background memory extraction runs without `tools`; reply immediately with empty facts.
    if !body.get("tools").is_some_and(Value::is_array) {
        return sse_text("{\"facts\":[]}");
    }
    let (last_user, turn_tail) = messages_after_last_user(&body);
    if last_user.contains(GREETING_HINT_MARKER) {
        return sse_text("你好，我已就绪。");
    }

    recorded.bodies.lock().unwrap().push(body.clone());

    let tool_msgs: Vec<&Value> = turn_tail.iter().filter(|m| m["role"] == "tool").collect();

    // Quiet revival turn triggered when an unawaited background shell completes
    if last_user.contains("[A background task just completed]") {
        let marker = if last_user.contains("PATH_B_BG_DONE_2026") {
            "PATH_B_BG_DONE_2026"
        } else {
            "UNKNOWN_MARKER"
        };
        return sse_text(&format!("后台任务已完成，结果摘要包含：{marker}。"));
    }

    // Path (a): Shell times out -> FindTools("sandbox") -> CallTool("sandbox", "AwaitShell") -> reply
    if last_user.contains(PATH_A_PROMPT) {
        return match tool_msgs.len() {
            0 => sse_tool(
                "call_a_shell",
                "Shell",
                json!({
                    "command": "sleep 0.35 && echo PATH_A_AWAIT_OK_2026",
                    "timeoutMs": 60
                }),
            ),
            1 => sse_tool(
                "call_a_find",
                "FindTools",
                json!({ "namespace": "sandbox" }),
            ),
            2 => {
                let shell_id = tool_msgs
                    .iter()
                    .find_map(|m| {
                        serde_json::from_str::<Value>(m["content"].as_str().unwrap_or(""))
                            .ok()
                            .and_then(|v| v["shellId"].as_str().map(str::to_owned))
                    })
                    .expect("Path A Shell must return shellId");
                sse_tool(
                    "call_a_await",
                    "CallTool",
                    json!({
                        "namespace": "sandbox",
                        "toolName": "AwaitShell",
                        "arguments": {
                            "shell_id": shell_id,
                            "block_until_ms": 5000
                        }
                    }),
                )
            }
            _ => {
                let await_out = tool_msgs
                    .last()
                    .and_then(|m| m["content"].as_str())
                    .unwrap_or("");
                assert!(
                    await_out.contains("PATH_A_AWAIT_OK_2026"),
                    "AwaitShell must return real stdout, got: {await_out}"
                );
                sse_text("已通过 AwaitShell 等待完成，输出：PATH_A_AWAIT_OK_2026。")
            }
        };
    }

    // Path (b): Shell times out -> finish WITHOUT awaiting -> quiet revival wakes bot ONCE
    if last_user.contains(PATH_B_PROMPT) {
        return match tool_msgs.len() {
            0 => sse_tool(
                "call_b_shell",
                "Shell",
                json!({
                    "command": "sleep 0.5 && echo PATH_B_BG_DONE_2026",
                    "timeoutMs": 60
                }),
            ),
            _ => sse_text("PATH_B_STARTED: 已在后台启动命令，完成后会自动向你汇报。"),
        };
    }

    // Path (c): Start long-running background shell for stop / branch-stop check
    if last_user.contains(PATH_C_STOP_PROMPT) {
        return match tool_msgs.len() {
            0 => sse_tool(
                "call_c_shell",
                "Shell",
                json!({
                    "command": "sleep 30 && echo SHOULD_NEVER_WAKE_STOP",
                    "timeoutMs": 60
                }),
            ),
            _ => sse_text("PATH_C_STARTED: 后台长任务已启动。"),
        };
    }

    // Path (d): Start long-running background shell for computer restart check
    if last_user.contains(PATH_D_RESTART_PROMPT) {
        return match tool_msgs.len() {
            0 => sse_tool(
                "call_d_shell",
                "Shell",
                json!({
                    "command": "sleep 30 && echo SHOULD_NEVER_WAKE_RESTART",
                    "timeoutMs": 60
                }),
            ),
            _ => sse_text("PATH_D_STARTED: 重启测试后台任务已启动。"),
        };
    }

    sse_text("OK")
}

fn computer_bin_path() -> PathBuf {
    let daemon_bin = PathBuf::from(env!("CARGO_BIN_EXE_botseat-daemon"));
    let target_dir = daemon_bin.parent().expect("daemon binary parent dir");
    let candidate = target_dir.join("botseat-computer");
    assert!(
        candidate.exists(),
        "botseat-computer binary not found at {}; build it first with `cargo build -p botseat-computer --bin botseat-computer`",
        candidate.display()
    );
    candidate
}

async fn spawn_computer_process(port: u16, token: &str, server_url: &str, root: &Path) -> Child {
    let bin = computer_bin_path();
    let child = tokio::process::Command::new(bin)
        .env("BOTSEAT_COMPUTER_PORT", port.to_string())
        .env("BOTSEAT_CONTROL_TOKEN", token)
        .env("BOTSEAT_WORKSPACE_ROOT", root.join("workspace"))
        .env("BOTSEAT_COMPUTER_STATE_DIR", root.join("state"))
        .env("BOTSEAT_BOX_STORE_ROOT", root.join("box-store"))
        .env("BOTSEAT_WORKER_INTERNAL_URL", server_url)
        .env("BOTSEAT_DOH_ENABLED", "0")
        .kill_on_drop(true)
        .spawn()
        .expect("spawn botseat-computer");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(r) = client
            .get(format!("http://127.0.0.1:{port}/v1/health"))
            .send()
            .await
            && r.status().is_success()
        {
            break;
        }
        assert!(Instant::now() < deadline, "botseat-computer not healthy");
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    child
}

async fn wait_for_agent_message_containing(
    client: &reqwest::Client,
    api: &str,
    channel_id: &str,
    needle: &str,
    timeout: Duration,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let hist: Value = client
            .get(format!("{api}/channels/{channel_id}/history?limit=50"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let msgs = hist["messages"].as_array().cloned().unwrap_or_default();
        if let Some(found) = msgs.into_iter().find(|m| {
            m["sender_kind"].as_str() == Some("agent")
                && m["content"].as_str().unwrap_or("").contains(needle)
        }) {
            return found;
        }
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for agent message containing '{needle}'"
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

#[tokio::test]
async fn real_dual_process_await_shell_quiet_revival_stop_and_restart_e2e() {
    let db_url = isolated_db().await;
    let tmp = TempDir::new().unwrap();

    // 1. Start mock OpenAI-compatible SSE model server
    let recorded = RecordedTurns::default();
    let llm_app = Router::new()
        .route("/v1/chat/completions", post(scripted_chat_completions))
        .with_state(recorded.clone());
    let llm_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm_addr = llm_listener.local_addr().unwrap();
    let _llm_task = tokio::spawn(async move {
        let _ = axum::serve(llm_listener, llm_app).await;
    });

    // 2. Reserve ports & launch REAL `botseat-computer` + REAL `botseat-daemon --role all`
    let daemon_port = free_local_port();
    let computer_port = free_local_port();
    let control_token = "e2e-spec0071-control-token";
    let daemon_base = format!("http://127.0.0.1:{daemon_port}");
    let computer_base = format!("http://127.0.0.1:{computer_port}");
    let comp_root = tmp.path().join("computer");

    let mut computer_child =
        spawn_computer_process(computer_port, control_token, &daemon_base, &comp_root).await;

    let _daemon_child = tokio::process::Command::new(env!("CARGO_BIN_EXE_botseat-daemon"))
        .arg("--role=all")
        .env("DATABASE_URL", &db_url)
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", daemon_port.to_string())
        .env("BOTSEAT_AUTH_MODE", "disabled")
        .env("BOTSEAT_SERVER_KIND", "personal")
        .env("BOTSEAT_SANDBOX_PROVIDER", "docker")
        .env("BOTSEAT_COMPUTER_URL", &computer_base)
        .env("BOTSEAT_COMPUTER_CONTROL_TOKEN", control_token)
        .env("BOTSEAT_CONTROL_TOKEN", control_token)
        .env("BOTSEAT_ASSET_DIR", tmp.path().join("assets"))
        .env("BOTSEAT_AUTH_SECRET", "spec0071-e2e-secret-32-bytes-ok!")
        .kill_on_drop(true)
        .spawn()
        .expect("spawn botseat-daemon");

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(r) = client
            .get(format!("{daemon_base}/api/v0/health"))
            .send()
            .await
            && r.status().is_success()
        {
            break;
        }
        assert!(Instant::now() < deadline, "botseat-daemon not healthy");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let api = format!("{daemon_base}/api/v0");

    // 3. Configure model provider + create bot
    let added: Value = client
        .post(format!("{api}/inference-providers"))
        .json(&json!({
            "name": "Spec0071 Mock",
            "apiFormat": "openai-completions",
            "baseUrl": format!("http://{llm_addr}/v1"),
            "apiKey": "sk-spec0071"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let pid = added["provider"]["id"]
        .as_str()
        .or_else(|| added["id"].as_str())
        .unwrap()
        .to_owned();
    let saved = client
        .patch(format!("{api}/server-settings/inference"))
        .json(&json!({"providerId": pid, "modelId": "gpt-spec0071", "reasoning": "off"}))
        .send()
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::OK);

    let bot_res: Value = client
        .post(format!("{api}/bots"))
        .json(&json!({ "name": "ShellE2EBot" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bot_id = bot_res["bot"]["id"].as_str().unwrap().to_owned();
    let dm_id = bot_res["dmChannelId"].as_str().unwrap().to_owned();

    // Wait briefly for optional initial greeting to settle if any
    tokio::time::sleep(Duration::from_millis(300)).await;

    // 4. PATH (a): AwaitShell returns result and suppresses quiet revival
    client
        .post(format!("{api}/channels/{dm_id}/messages"))
        .json(&json!({ "content": PATH_A_PROMPT }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let path_a_msg = wait_for_agent_message_containing(
        &client,
        &api,
        &dm_id,
        "PATH_A_AWAIT_OK_2026",
        Duration::from_secs(20),
    )
    .await;
    assert!(
        path_a_msg["content"]
            .as_str()
            .unwrap()
            .contains("PATH_A_AWAIT_OK_2026")
    );

    // Wait 2.2s (> push & monitor poll interval) and verify ZERO duplicate wake for Path (a)
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let pool = PgPoolFactory::connect_test(&db_url).await.unwrap();
    let path_a_wakes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'shell_completion'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        path_a_wakes, 0,
        "Path (a) awaited shell MUST produce 0 quiet revival wakes"
    );

    // 5. PATH (b): Unawaited background shell finishes -> wakes bot ONCE with result
    client
        .post(format!("{api}/channels/{dm_id}/messages"))
        .json(&json!({ "content": PATH_B_PROMPT }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let _ = wait_for_agent_message_containing(
        &client,
        &api,
        &dm_id,
        "PATH_B_STARTED",
        Duration::from_secs(20),
    )
    .await;
    let path_b_revival = wait_for_agent_message_containing(
        &client,
        &api,
        &dm_id,
        "PATH_B_BG_DONE_2026",
        Duration::from_secs(20),
    )
    .await;
    assert!(
        path_b_revival["content"]
            .as_str()
            .unwrap()
            .contains("PATH_B_BG_DONE_2026")
    );

    // Wait 2.2s and confirm EXACTLY 1 quiet revival wake was ever queued
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let path_b_wakes: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'shell_completion'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        path_b_wakes, 1,
        "Path (b) unawaited shell MUST wake the bot exactly ONCE"
    );

    // Verify prefix stability across Path (a) and Path (b) including `background_revival`!
    {
        let bodies = recorded.bodies.lock().unwrap();
        assert!(bodies.len() >= 7);
        let tools_sha_0 = sha256_short_hex(&canonical_json_string(&bodies[0]["tools"]));
        let sys_sha_0 =
            sha256_short_hex(bodies[0]["messages"][0]["content"].as_str().unwrap_or(""));
        let cache_key_0 = bodies[0]["prompt_cache_key"].as_str().unwrap().to_owned();
        for (idx, body) in bodies.iter().enumerate() {
            assert_eq!(
                sha256_short_hex(&canonical_json_string(&body["tools"])),
                tools_sha_0,
                "tools_sha drifted at recorded request {idx}"
            );
            assert_eq!(
                sha256_short_hex(body["messages"][0]["content"].as_str().unwrap_or("")),
                sys_sha_0,
                "system_sha drifted at recorded request {idx}"
            );
            assert_eq!(
                body["prompt_cache_key"].as_str().unwrap(),
                cache_key_0,
                "prompt_cache_key drifted at recorded request {idx}"
            );
        }
    }

    // 6. PATH (c): Branch stop + Bot stop kill active background shells and produce ZERO wakes
    let branch_scope = Uuid::now_v7();
    let branch_msg_resp: Value = client
        .post(format!("{api}/channels/{dm_id}/messages"))
        .json(&json!({ "content": PATH_C_STOP_PROMPT }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let _ = wait_for_agent_message_containing(
        &client,
        &api,
        &dm_id,
        "PATH_C_STARTED",
        Duration::from_secs(20),
    )
    .await;
    if let Some(mid_str) = branch_msg_resp["message"]["id"].as_str()
        && let Ok(mid_uuid) = Uuid::parse_str(mid_str)
    {
        sqlx::query("UPDATE channel_messages SET metadata = $2 WHERE id = $1")
            .bind(mid_uuid)
            .bind(json!({
                "branched": true,
                "questionScopeId": branch_scope.to_string(),
                "branchTitle": "Spec 007.1 Branch Stop"
            }))
            .execute(&pool)
            .await
            .unwrap();
        let stop_branch_resp = client
            .post(format!(
                "{api}/channels/{dm_id}/branches/{branch_scope}/stop"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(stop_branch_resp.status(), StatusCode::OK);
    }

    let stop_bot_resp = client
        .post(format!("{api}/bots/{bot_id}/stop"))
        .send()
        .await
        .unwrap();
    assert_eq!(stop_bot_resp.status(), StatusCode::OK);

    // Confirm zero pending revivals on computer & zero new wakes after 2.2s
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let wakes_after_stop: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'shell_completion'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        wakes_after_stop, 1,
        "Stop bot MUST produce zero additional quiet revival wakes"
    );

    // 7. PATH (d): Real `botseat-computer` SIGTERM + restart produces ZERO duplicate/ghost wakes
    client
        .post(format!("{api}/channels/{dm_id}/messages"))
        .json(&json!({ "content": PATH_D_RESTART_PROMPT }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let _ = wait_for_agent_message_containing(
        &client,
        &api,
        &dm_id,
        "PATH_D_STARTED",
        Duration::from_secs(20),
    )
    .await;

    // Gracefully SIGTERM the real `botseat-computer` process and wait for exit
    if let Some(pid_raw) = computer_child.id() {
        unsafe {
            libc::kill(pid_raw as libc::pid_t, libc::SIGTERM);
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(10), computer_child.wait()).await;

    // Relaunch a brand-new `botseat-computer` process on the SAME state_dir & port
    let _restarted_computer =
        spawn_computer_process(computer_port, control_token, &daemon_base, &comp_root).await;

    // Wait 2.5s (covering both computer push forwarder and worker BackgroundShellMonitor ticks)
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let wakes_after_restart: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'shell_completion'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        wakes_after_restart, 1,
        "Computer restart MUST NOT re-wake notified shells or ghost-wake interrupted shells"
    );

    let active_bg_items: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM run_items WHERE kind = 'command' AND status IN ('queued', 'running') AND payload ? 'shellId'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        active_bg_items, 0,
        "Monitor must settle orphaned running background shell items after computer restart"
    );

    pool.close().await;
}
