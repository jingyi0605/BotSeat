//! Real end-to-end tests for `botseat-computer` (`FP-047`, `FP-049`, `FP-050`, `FP-052`,
//! `FP-053`, `FP-054`, `FP-055`, `FP-057`, `FP-058`, `FP-059`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use axum::extract::ws::WebSocketUpgrade;
use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_computer::browser::{
    ALL_18_BROWSER_TOOLS, BrowserAuthoritySnapshot, BrowserBroker, BrowserProfileAuthority,
    BrowserProfileMode, BrowserToolExecutor, BrowserToolRequest, NativeCdpClient,
};
use botseat_computer::installs::{
    AptPackageEntry, ImageRuntimeVersions, PackageReplayManager, save_packages_manifest,
};
use botseat_computer::network::NetworkProbeRunner;
use botseat_computer::runtime::{
    AcpRuntimeAdapter, AgentRuntimeAdapter, ComputerTurnRequest, SendToUserSpeech, VoiceNarrator,
};
use botseat_computer::tools::office_spreadsheet::{
    SpreadsheetCell, SpreadsheetSheet, WorkbookData,
};
use botseat_computer::{ComputerAppState, build_computer_router};
use botseat_core::enums::SpaceType;
use botseat_core::execution_env::{
    AcpEnterprisePolicy, AllowedAcpAdapter, DiskPressureLevel, RuntimeEngineKind,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::net::TcpListener;

async fn spawn_computer_server(token: &str) -> (String, ComputerAppState, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let state = ComputerAppState::initialize(
        token.to_owned(),
        tmp.path().join("workspace"),
        tmp.path().join("state"),
        tmp.path().join("box-store"),
    )
    .unwrap();
    let app = build_computer_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), state, tmp)
}

#[tokio::test]
async fn control_plane_8790_auth_epoch_paths_pty_excel_storage_drain_and_wipe_e2e() {
    let token = "super-secret-8790-token";
    let (base, state, _tmp) = spawn_computer_server(token).await;
    let client = reqwest::Client::new();

    // 1. Unauthenticated /health/live & /health succeed; /health/authenticated rejects missing token.
    let live = client
        .get(format!("{base}/health/live"))
        .send()
        .await
        .unwrap();
    assert_eq!(live.status(), 200);
    let unauth = client
        .get(format!("{base}/health/authenticated"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), 401);

    let auth_ok = client
        .get(format!("{base}/health/authenticated"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(auth_ok.status(), 200);

    // 2. Monotonic X-BotSeat-Control-Epoch gate: advance 1 -> 5, reject stale 4 (409), reject 0 (400).
    let adv = client
        .get(format!("{base}/v1/task-capabilities"))
        .bearer_auth(token)
        .header("X-BotSeat-Control-Epoch", "5")
        .send()
        .await
        .unwrap();
    assert_eq!(adv.status(), 200);
    let caps: Value = adv.json().await.unwrap();
    assert_eq!(caps["defaultRuntimeEngine"], "native");
    assert!(
        !caps["registeredEngines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "pi"),
        "legacy 'pi' engine must never appear in registeredEngines"
    );

    let stale = client
        .get(format!("{base}/v1/system/telemetry"))
        .bearer_auth(token)
        .header("X-BotSeat-Control-Epoch", "4")
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), 409);
    let stale_body: Value = stale.json().await.unwrap();
    assert_eq!(stale_body["error"], "env_control_token_epoch_stale");
    assert_eq!(stale_body["currentControlEpoch"], 5);

    let bad_epoch = client
        .get(format!("{base}/v1/system/telemetry"))
        .bearer_auth(token)
        .header("X-BotSeat-Control-Epoch", "0")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_epoch.status(), 400);

    // 3. Workspace creation + path traversal denial
    let ws_ok = client
        .put(format!("{base}/v1/workspaces/bot-alpha"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(ws_ok.status(), 200);

    let traversal = client
        .put(format!("{base}/v1/directories"))
        .bearer_auth(token)
        .json(&json!({ "path": "../../etc/evil" }))
        .send()
        .await
        .unwrap();
    assert_eq!(traversal.status(), 400);

    // 4. Real PTY Shell execution: inline completion + background promotion + AwaitShell + quiet revival
    let exec_fast = client
        .post(format!("{base}/v1/sandbox/exec"))
        .bearer_auth(token)
        .json(&json!({
            "botId": "bot-alpha",
            "runId": "run-1",
            "command": "echo hello_pty_world",
            "timeoutMs": 5000
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(exec_fast.status(), 200);
    let fast_body: Value = exec_fast.json().await.unwrap();
    assert_eq!(fast_body["status"], "completed");
    assert!(
        fast_body["stdout"]
            .as_str()
            .unwrap()
            .contains("hello_pty_world")
    );

    // Promote slow command to background and verify quiet revival when NOT awaited!
    let mut revival_rx = state.shells.subscribe_revivals();
    let bg_res = state
        .shells
        .run_command(
            "bot-alpha".into(),
            Some("run-bg".into()),
            "sleep 0.25 && echo bg_done_marker".into(),
            Some(state.workspace_root.clone()),
            Duration::from_millis(50),
        )
        .await
        .unwrap();
    assert_eq!(bg_res.status, "running");
    let revival = tokio::time::timeout(Duration::from_secs(5), revival_rx.recv())
        .await
        .expect("quiet revival must fire")
        .unwrap();
    assert_eq!(revival.shell_id, bg_res.shell_id);
    assert_eq!(revival.status, "completed");
    assert!(revival.output_tail.contains("bg_done_marker"));

    // Promote another slow command and AwaitShell it via HTTP `/v1/sandbox/await-shell` ->
    // MUST return completed result and suppress duplicate quiet revival!
    let exec_bg = client
        .post(format!("{base}/v1/sandbox/exec"))
        .bearer_auth(token)
        .json(&json!({
            "botId": "bot-alpha",
            "runId": "run-await",
            "command": "sleep 0.2 && echo awaited_http_ok",
            "timeoutMs": 40
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(exec_bg.status(), 200);
    let exec_bg_body: Value = exec_bg.json().await.unwrap();
    assert_eq!(exec_bg_body["status"], "running");
    let awaited_sid = exec_bg_body["shellId"].as_str().unwrap().to_owned();

    let await_http = client
        .post(format!("{base}/v1/sandbox/await-shell"))
        .bearer_auth(token)
        .json(&json!({
            "botId": "bot-alpha",
            "shellId": awaited_sid,
            "blockUntilMs": 5000
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(await_http.status(), 200);
    let await_body: Value = await_http.json().await.unwrap();
    assert_eq!(await_body["status"], "completed");
    assert!(
        await_body["output"]
            .as_str()
            .unwrap()
            .contains("awaited_http_ok")
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(120), revival_rx.recv())
            .await
            .is_err(),
        "AwaitShell must suppress duplicate quiet revival"
    );

    // Pull pending revivals via `/v1/sandbox/shell-completions` & acknowledge via `/ack`
    let comp_list = client
        .get(format!(
            "{base}/v1/sandbox/shell-completions?botId=bot-alpha"
        ))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(comp_list.status(), 200);
    let comp_json: Value = comp_list.json().await.unwrap();
    let completions = comp_json["completions"].as_array().unwrap();
    assert!(
        completions.iter().any(|c| c["shellId"] == bg_res.shell_id),
        "Unawaited background shell must appear in GET /v1/sandbox/shell-completions"
    );
    assert!(
        !completions.iter().any(|c| c["shellId"] == awaited_sid),
        "Awaited background shell must NOT appear in GET /v1/sandbox/shell-completions"
    );
    let ack_resp = client
        .post(format!("{base}/v1/sandbox/shell-completions/ack"))
        .bearer_auth(token)
        .json(&json!({ "shellIds": [bg_res.shell_id] }))
        .send()
        .await
        .unwrap();
    assert_eq!(ack_resp.status(), 200);
    assert_eq!(ack_resp.json::<Value>().await.unwrap()["acked"], 1);
    let comp_after: Value = client
        .get(format!(
            "{base}/v1/sandbox/shell-completions?botId=bot-alpha"
        ))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        comp_after["completions"].as_array().unwrap().is_empty(),
        "Acknowledged completion must no longer appear in pending list"
    );

    // Stop long-running shell via HTTP endpoint
    let bg_kill = state
        .shells
        .run_command(
            "bot-alpha".into(),
            Some("run-kill".into()),
            "sleep 30".into(),
            Some(state.workspace_root.clone()),
            Duration::from_millis(50),
        )
        .await
        .unwrap();
    assert_eq!(bg_kill.status, "running");
    let stop_resp = client
        .post(format!(
            "{base}/v1/bots/bot-alpha/background-shells/stop-runs"
        ))
        .bearer_auth(token)
        .json(&json!({ "runIds": ["run-kill"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(stop_resp.status(), 200);
    let stop_json: Value = stop_resp.json().await.unwrap();
    assert_eq!(stop_json["stopped"], 1);

    // 5. Real pure Rust Excel write + read round-trip over 8790 HTTP
    let wb = WorkbookData {
        sheets: vec![SpreadsheetSheet {
            name: "Budget".into(),
            rows: vec![
                vec![
                    SpreadsheetCell::String("Item".into()),
                    SpreadsheetCell::String("Cost".into()),
                ],
                vec![
                    SpreadsheetCell::String("Server".into()),
                    SpreadsheetCell::Float(99.5),
                ],
            ],
        }],
    };
    let xl_w = client
        .post(format!("{base}/v1/sandbox/excel/write"))
        .bearer_auth(token)
        .json(&json!({
            "path": "bot-alpha/budget.xlsx",
            "workbook": wb,
            "boldHeaderRow": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(xl_w.status(), 200);

    let xl_r = client
        .post(format!("{base}/v1/sandbox/excel/read"))
        .bearer_auth(token)
        .json(&json!({ "path": "bot-alpha/budget.xlsx" }))
        .send()
        .await
        .unwrap();
    assert_eq!(xl_r.status(), 200);
    let read_wb: WorkbookData = xl_r.json().await.unwrap();
    assert_eq!(read_wb.sheets[0].name, "Budget");
    assert_eq!(read_wb.sheets[0].rows[1][1], SpreadsheetCell::Float(99.5));

    // 6. Agent store ETag / 304 + reconcile quarantine + box-store snapshot & GC + disk pressure
    for b in ["bot-alpha", "bot-keep", "bot-rogue"] {
        client
            .put(format!("{base}/v1/agent-stores/{b}"))
            .bearer_auth(token)
            .json(&json!({ "bot": b }))
            .send()
            .await
            .unwrap();
    }
    let list1 = client
        .get(format!("{base}/v1/agent-stores"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(list1.status(), 200);
    let etag = list1
        .headers()
        .get("etag")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let list304 = client
        .get(format!("{base}/v1/agent-stores"))
        .bearer_auth(token)
        .header("If-None-Match", &etag)
        .send()
        .await
        .unwrap();
    assert_eq!(list304.status(), 304);

    let rec = client
        .post(format!("{base}/v1/agent-stores/reconcile"))
        .bearer_auth(token)
        .json(&json!({ "knownBotIds": ["bot-alpha", "bot-keep"] }))
        .send()
        .await
        .unwrap();
    let rec_body: Value = rec.json().await.unwrap();
    assert_eq!(rec_body["quarantined"], json!(["bot-rogue"]));

    // Disk pressure hysteresis & once-per-episode reminder
    let total = 100 * 1024 * 1024 * 1024u64;
    let st = state
        .disk_pressure
        .observe(7 * 1024 * 1024 * 1024, total)
        .unwrap();
    assert_eq!(st.level, DiskPressureLevel::Soft);
    assert!(
        state
            .disk_pressure
            .maybe_reminder_for_bot("bot-alpha")
            .unwrap()
            .is_some()
    );
    assert!(
        state
            .disk_pressure
            .maybe_reminder_for_bot("bot-alpha")
            .unwrap()
            .is_none(),
        "bot must be reminded at most once per low-disk episode"
    );

    // 7. Screen slot + clipboard + desktop_required=false refusal + honest 503 when no real X11 frame
    let headless_screen = client
        .get(format!("{base}/v1/screens/bot-alpha"))
        .bearer_auth(token)
        .header("X-BotSeat-Desktop-Required", "false")
        .send()
        .await
        .unwrap();
    assert_eq!(headless_screen.status(), 409);

    // P0-2: `/v1/turns` with `runtimeEngine=native` MUST reject with 410 Gone (never fake turn.completed!)
    let native_turn = client
        .post(format!("{base}/v1/turns"))
        .bearer_auth(token)
        .json(&json!({
            "runId": "run-native-rejected",
            "botId": "bot-alpha",
            "runtimeEngine": "native",
            "prompt": "hello"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(native_turn.status(), 410);
    assert_eq!(
        native_turn.json::<Value>().await.unwrap()["error"],
        "native_runtime_moved_to_worker"
    );

    // P0-1: Without live X11 or injected capture, `/v1/screens/bot-no-screen/frame` MUST return honest 503 (no 1x1 fake PNG!)
    let no_frame = client
        .get(format!("{base}/v1/screens/bot-no-screen/frame"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(no_frame.status(), 503);

    // P0-4: Remote workspace archive GET -> delete -> PUT roundtrip on `:8790`
    std::fs::write(
        state.workspace_root.join("bot-alpha/note.txt"),
        "archive-check-ok",
    )
    .unwrap();
    let arch_get = client
        .get(format!("{base}/v1/workspace/archive/bot-alpha"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(arch_get.status(), 200);
    let orig_sha = arch_get
        .headers()
        .get("x-botseat-archive-sha256")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let gz_bytes = arch_get.bytes().await.unwrap();
    std::fs::remove_dir_all(state.workspace_root.join("bot-alpha")).unwrap();
    assert!(!state.workspace_root.join("bot-alpha/note.txt").exists());
    let arch_put = client
        .put(format!("{base}/v1/workspace/archive/bot-alpha"))
        .bearer_auth(token)
        .header("content-type", "application/gzip")
        .body(gz_bytes)
        .send()
        .await
        .unwrap();
    assert_eq!(arch_put.status(), 200);
    let put_json: Value = arch_put.json().await.unwrap();
    assert_eq!(put_json["sha256"], orig_sha);
    assert_eq!(
        std::fs::read_to_string(state.workspace_root.join("bot-alpha/note.txt")).unwrap(),
        "archive-check-ok"
    );

    let screen_ok = client
        .get(format!("{base}/v1/screens/bot-alpha"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(screen_ok.status(), 200);
    let screen_json: Value = screen_ok.json().await.unwrap();
    assert_eq!(screen_json["viewerPassword"].as_str().unwrap().len(), 8);

    // Takeover + clipboard paste/copy
    let tk = client
        .post(format!("{base}/v1/screens/bot-alpha/takeover"))
        .bearer_auth(token)
        .json(&json!({ "active": true, "controlId": "viewer-1" }))
        .send()
        .await
        .unwrap();
    assert_eq!(tk.status(), 200);
    let tk_body: Value = tk.json().await.unwrap();
    let generation = tk_body["controlSession"]["generation"].as_u64().unwrap();

    let clip_p = client
        .post(format!("{base}/v1/screens/bot-alpha/clipboard"))
        .bearer_auth(token)
        .json(&json!({
            "operation": "paste",
            "text": "hello clipboard",
            "controlId": "viewer-1",
            "generation": generation
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(clip_p.status(), 200);
    let clip_c = client
        .post(format!("{base}/v1/screens/bot-alpha/clipboard"))
        .bearer_auth(token)
        .json(&json!({
            "operation": "copy",
            "controlId": "viewer-1",
            "generation": generation
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        clip_c.json::<Value>().await.unwrap()["text"],
        "hello clipboard"
    );

    // 8. bots_only wipe removes ONLY bot-alpha and preserves bot-keep!
    let wipe_bot = client
        .post(format!("{base}/v1/runtime/wipe-user-state"))
        .bearer_auth(token)
        .json(&json!({ "mode": "bots_only", "botIds": ["bot-alpha"] }))
        .send()
        .await
        .unwrap();
    assert_eq!(wipe_bot.status(), 200);
    assert!(!state.workspace_root.join("bot-alpha").exists());
    let stores_after = state.agent_stores.list_with_etag().unwrap();
    assert_eq!(stores_after.stores.len(), 1);
    assert_eq!(stores_after.stores[0].bot_id, "bot-keep");

    // 9. Drain transitions to draining and blocks new business requests with 409 env_frozen_by_lifecycle
    let drain = client
        .post(format!("{base}/v1/runtime/drain"))
        .bearer_auth(token)
        .json(&json!({ "mode": "drain", "controlTokenEpoch": 6, "reason": "switch" }))
        .send()
        .await
        .unwrap();
    assert_eq!(drain.status(), 200);
    let blocked = client
        .put(format!("{base}/v1/workspaces/bot-new"))
        .bearer_auth(token)
        .header("X-BotSeat-Control-Epoch", "6")
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), 409);
    assert_eq!(
        blocked.json::<Value>().await.unwrap()["error"],
        "env_frozen_by_lifecycle"
    );

    // 10. Injected wipe failure MUST return 500 env_wipe_failed with failedSteps (never swallow!)
    *state.injected_wipe_failure.lock().unwrap() = Some("mock_storage_step".into());
    let wipe_fail = client
        .post(format!("{base}/v1/runtime/wipe-user-state"))
        .bearer_auth(token)
        .json(&json!({ "mode": "wipe_all", "controlTokenEpoch": 6 }))
        .send()
        .await
        .unwrap();
    assert_eq!(wipe_fail.status(), 500);
    let wf_body: Value = wipe_fail.json().await.unwrap();
    assert_eq!(wf_body["wiped"], false);
    assert_eq!(wf_body["error"], "env_wipe_failed");
    assert!(!wf_body["failedSteps"].as_array().unwrap().is_empty());

    // Clear injected failure -> wipe_all succeeds cleanly
    *state.injected_wipe_failure.lock().unwrap() = None;
    let wipe_ok = client
        .post(format!("{base}/v1/runtime/wipe-user-state"))
        .bearer_auth(token)
        .json(&json!({ "mode": "wipe_all", "controlTokenEpoch": 6 }))
        .send()
        .await
        .unwrap();
    assert_eq!(wipe_ok.status(), 200);
    assert_eq!(wipe_ok.json::<Value>().await.unwrap()["wiped"], true);
}

#[tokio::test]
async fn native_ws_cdp_all_18_tools_and_browser_broker_isolation_e2e() {
    // Spin up a real local HTTP + WebSocket mock Chromium CDP server.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/devtools/browser/test");
    let ws_url_clone = ws_url.clone();

    let app = Router::new()
        .route(
            "/json/version",
            get(move || {
                let u = ws_url_clone.clone();
                async move { Json(json!({ "webSocketDebuggerUrl": u })) }
            }),
        )
        .route(
            "/devtools/browser/test",
            get(|ws: WebSocketUpgrade| async move {
                ws.on_upgrade(|mut socket| async move {
                    while let Some(Ok(msg)) = socket.next().await {
                        if let axum::extract::ws::Message::Text(txt) = msg
                            && let Ok(req) = serde_json::from_str::<Value>(&txt)
                        {
                            let id = req["id"].as_u64().unwrap_or(0);
                            let method = req["method"].as_str().unwrap_or("");
                            let result = match method {
                                "Page.getNavigationHistory" => json!({
                                    "currentIndex": 1,
                                    "entries": [{ "id": 10 }, { "id": 11 }]
                                }),
                                "Page.captureScreenshot" => json!({ "data": "iVBORw0KGgo=" }),
                                _ => json!({ "ok": true, "method": method }),
                            };
                            let resp = json!({ "id": id, "result": result });
                            let _ = socket
                                .send(axum::extract::ws::Message::Text(resp.to_string().into()))
                                .await;
                        }
                    }
                })
            }),
        );
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let cdp = NativeCdpClient::connect_via_http(&format!("http://{addr}"))
        .await
        .unwrap();
    let exec = BrowserToolExecutor::new(&cdp);

    // Exercise ALL 18 standard browser_* tools over real WebSocket CDP!
    let sample_args = |tool: &str| -> Value {
        match tool {
            "browser_navigate" => json!({ "url": "https://example.com" }),
            "browser_tabs" => json!({ "action": "list" }),
            "browser_click" => json!({ "x": 100, "y": 200 }),
            "browser_type" => json!({ "text": "hello" }),
            "browser_press_key" => json!({ "key": "Enter" }),
            "browser_fill_form" => json!({ "fields": [{ "name": "email", "value": "a@b.c" }] }),
            "browser_select_option" => json!({ "selector": "#plan", "value": "pro" }),
            "browser_hover" => json!({ "x": 10, "y": 20 }),
            "browser_drag" => json!({ "fromX": 1, "fromY": 2, "toX": 50, "toY": 60 }),
            "browser_find" => json!({ "query": "Sign in" }),
            "browser_file_upload" => json!({ "nodeId": 7, "files": ["/workspace/a.txt"] }),
            "browser_handle_dialog" => json!({ "accept": true }),
            "browser_wait_for" => json!({ "ms": 5 }),
            "browser_run_code" => json!({ "code": "1 + 1" }),
            _ => json!({}),
        }
    };

    assert_eq!(ALL_18_BROWSER_TOOLS.len(), 18);
    for tool in ALL_18_BROWSER_TOOLS {
        let res = exec
            .execute(&BrowserToolRequest {
                tool: (*tool).to_owned(),
                args: sample_args(tool),
            })
            .await
            .unwrap_or_else(|e| panic!("browser tool '{tool}' failed: {e}"));
        assert!(res.ok);
    }

    // Exercise `:8790` `/v1/browser/call` & `/v1/browser/status` wired to external WS CDP (`P0-1`)
    let (comp_base, comp_state, _comp_tmp) = spawn_computer_server("browser-tok").await;
    comp_state
        .browser_runtime
        .register_external_cdp_url("bot-cdp", ws_url.clone(), 9300)
        .await;
    let http = reqwest::Client::new();
    let call_resp = http
        .post(format!("{comp_base}/v1/browser/call"))
        .bearer_auth("browser-tok")
        .json(&json!({
            "botId": "bot-cdp",
            "tool": "browser_navigate",
            "args": { "url": "https://example.com" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(call_resp.status(), 200);
    let call_json: Value = call_resp.json().await.unwrap();
    assert_eq!(call_json["ok"], true);
    assert_eq!(call_json["tool"], "browser_navigate");

    let status_resp = http
        .get(format!("{comp_base}/v1/browser/status"))
        .bearer_auth("browser-tok")
        .send()
        .await
        .unwrap();
    assert_eq!(status_resp.status(), 200);
    let status_json: Value = status_resp.json().await.unwrap();
    assert_eq!(status_json["instances"][0]["botId"], "bot-cdp");
    assert_eq!(status_json["instances"][0]["cdpConnected"], true);

    // Verify BrowserBroker encrypted shared sync + isolated separation + BrowserProfileAuthority
    let tmp = tempfile::tempdir().unwrap();
    let broker = BrowserBroker::new(tmp.path().to_path_buf());
    let shared_slot = broker
        .register_bot_profile("bot-shared", BrowserProfileMode::Shared)
        .unwrap();
    let _iso_slot = broker
        .register_bot_profile("bot-iso", BrowserProfileMode::Isolated)
        .unwrap();

    // Isolated bot MUST NOT mix modes or read/write shared BrowserBroker!
    assert!(
        broker
            .register_bot_profile("bot-iso", BrowserProfileMode::Shared)
            .is_err()
    );
    assert!(broker.read_shared_authority("bot-iso").is_err());

    let mut ls = BTreeMap::new();
    ls.insert(
        "https://example.com".into(),
        BTreeMap::from([("theme".into(), "dark".into())]),
    );
    broker
        .sync_from_shared_bot(
            "bot-shared",
            BrowserAuthoritySnapshot {
                revision: 0,
                cookies: vec![json!({ "name": "sid", "value": "abc" })],
                local_storage: ls,
                ..Default::default()
            },
        )
        .unwrap();

    // Reopen broker from disk -> encrypted browser-authority.json.enc survives restart!
    let reopened = BrowserBroker::new(tmp.path().to_path_buf());
    let snap = reopened.read_shared_authority("bot-shared-2").unwrap();
    assert_eq!(snap.cookies.len(), 1);
    assert_eq!(snap.cookies[0]["name"], "sid");

    // BrowserProfileAuthority atomic publish & hydrate
    let auth = BrowserProfileAuthority::new(tmp.path());
    std::fs::create_dir_all(shared_slot.join("Default")).unwrap();
    std::fs::write(shared_slot.join("Default/Bookmarks"), "{\"roots\":{}}").unwrap();
    assert_eq!(
        auth.publish_from_slot(&shared_slot, BrowserProfileMode::Shared)
            .unwrap(),
        1
    );
    assert!(
        auth.publish_from_slot(&shared_slot, BrowserProfileMode::Isolated)
            .is_err()
    );
    let new_slot = tmp.path().join("fresh-slot");
    assert_eq!(
        auth.hydrate_slot(&new_slot, BrowserProfileMode::Shared)
            .unwrap(),
        1
    );
    assert!(new_slot.join("Default/Bookmarks").is_file());
}

#[cfg(unix)]
#[tokio::test]
async fn acp_runtime_adapter_scrubs_secrets_uses_worker_proxy_and_pauses_on_crash_e2e() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("mock-acp.sh");
    // Emits env check + external side effect then crashes with exit 1 to trigger paused_needs_verification!
    std::fs::write(
        &script,
        r#"#!/bin/sh
if [ -n "$OPENAI_API_KEY" ] || [ -n "$DATABASE_URL" ] || [ -n "$BOTSEAT_CONTROL_TOKEN" ]; then
  echo '{"type":"error","message":"LEAKED_SECRET"}'
  exit 99
fi
echo "{\"type\":\"agent_message\",\"proxy\":\"$BOTSEAT_ACP_MODEL_PROXY_URL\",\"handle\":\"$BOTSEAT_ACP_ROUTE_HANDLE\"}"
echo '{"type":"side_effect.recorded","actionId":"act-1","actionType":"http_post","classification":"external_side_effect","targetSummary":"POST /pay","state":"pending_verify"}'
exit 1
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut adapter = AcpRuntimeAdapter::new(tmp.path().join("isolated"));
    adapter.register_binary("codex-acp", script);

    let policy = AcpEnterprisePolicy {
        enabled: true,
        allowed_adapters: vec![AllowedAcpAdapter {
            adapter_id: "codex-acp".into(),
            allowed_versions: vec!["1.0.0".into()],
        }],
    };

    // 1. Enterprise admission rejects non-hub_managed model source
    let bad_req = ComputerTurnRequest {
        run_id: "r-bad".into(),
        bot_id: "b1".into(),
        computer_id: Some("c1".into()),
        runtime_engine: RuntimeEngineKind::Acp,
        adapter_id: Some("codex-acp".into()),
        adapter_version: Some("1.0.0".into()),
        model_source_mode: Some("user_api_key".into()),
        requires_personal_login: false,
        space_type: Some(SpaceType::Enterprise),
        enterprise_policy: Some(policy.clone()),
        acp_model_proxy_url: None,
        acp_turn_token: None,
        prompt: "hi".into(),
        cwd: None,
        time_zone: None,
        ownership_epoch: 1,
        ..Default::default()
    };
    assert_eq!(
        adapter.execute_turn(&bad_req).await.unwrap_err().code(),
        "ACP_ADMISSION_DENIED"
    );

    // 2. Valid enterprise ACP turn with short-lived worker proxy token + crash -> paused_needs_verification + unknown usage
    let ok_req = ComputerTurnRequest {
        run_id: "r-ok".into(),
        bot_id: "b1".into(),
        computer_id: Some("c1".into()),
        runtime_engine: RuntimeEngineKind::Acp,
        adapter_id: Some("codex-acp".into()),
        adapter_version: Some("1.0.0".into()),
        model_source_mode: Some("hub_managed".into()),
        requires_personal_login: false,
        space_type: Some(SpaceType::Enterprise),
        enterprise_policy: Some(policy),
        acp_model_proxy_url: Some("http://worker:8787/api/internal/acp-model-proxy".into()),
        acp_turn_token: Some("acpt_short_lived_123".into()),
        prompt: "run".into(),
        cwd: None,
        time_zone: None,
        ownership_epoch: 2,
        ..Default::default()
    };
    let events = adapter.execute_turn(&ok_req).await.unwrap();
    let msg_ev = events
        .iter()
        .find(|e| e.event_type == "agent_message")
        .expect("agent_message");
    assert_eq!(
        msg_ev.payload["proxy"],
        "http://worker:8787/api/internal/acp-model-proxy"
    );
    assert_eq!(msg_ev.payload["handle"], "acpt_short_lived_123");

    let usage_ev = events
        .iter()
        .find(|e| e.event_type == "usage.reported")
        .expect("honest unknown usage event");
    assert_eq!(usage_ev.payload["usageStatus"], "unknown");
    assert!(usage_ev.payload.get("inputTokens").is_none());

    let done_ev = events
        .iter()
        .find(|e| e.event_type == "turn.completed")
        .expect("turn.completed");
    assert_eq!(
        done_ev.payload["pauseReasonCode"],
        "paused_needs_verification"
    );
    assert_eq!(done_ev.payload["externalSideEffectState"], "pending_verify");
}

#[tokio::test]
async fn voice_narrator_speech_stream_probes_and_package_replay_e2e() {
    // 1. VoiceNarrator silence timing, max 5 cap & zero secret/argument leakage
    let mut narrator = VoiceNarrator::new(0);
    assert!(narrator.maybe_narrate_tool(4_000, "Shell").is_none()); // < 3000 + 1500ms opening reserve
    let first = narrator
        .maybe_narrate_tool(4_600, "Shell")
        .expect("should narrate after 4500ms");
    assert!(first.contains("running a command"));
    assert!(!first.contains("/etc/shadow"));
    assert_eq!(narrator.said_log().len(), 1);
    assert!(narrator.hidden_context_reminder().is_some());

    // 2. SendToUserSpeech streaming chunker + abort-on-delivery-error
    let mut speech = SendToUserSpeech::default();
    let mut delivered = Vec::new();
    speech.push_delta("Hello world today! Next chunk fails.", |s| {
        if delivered.is_empty() {
            delivered.push(s.to_owned());
            Ok(())
        } else {
            Err("tts down".into())
        }
    });
    assert!(speech.is_aborted());
    assert_eq!(delivered, vec!["Hello world today!"]);

    // 3. NetworkProbeRunner against real local mock endpoints (egress + quality + caching)
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock_app = Router::new()
        .route(
            "/ipwho",
            get(|| async {
                Json(json!({
                    "ip": "203.0.113.42",
                    "country": "Singapore",
                    "city": "Singapore",
                    "connection": { "isp": "MockISP" }
                }))
            }),
        )
        .route("/trace", get(|| async { "fl=mock\n" }))
        .route("/down", get(|| async { vec![0x41u8; 1024 * 1024] }))
        .route("/up", post(|| async { "ok" }));
    tokio::spawn(async move {
        axum::serve(listener, mock_app).await.unwrap();
    });

    let probes = NetworkProbeRunner::with_endpoints(
        format!("http://{addr}/ipwho"),
        format!("http://{addr}/trace"),
        format!("http://{addr}/down"),
        format!("http://{addr}/up"),
    );
    let eg1 = probes.probe_egress(false).await.unwrap();
    assert_eq!(eg1.ip.as_deref(), Some("203.0.113.42"));
    assert!(eg1.secondary_reachable);
    assert!(!eg1.cached);
    let eg2 = probes.probe_egress(false).await.unwrap();
    assert!(eg2.cached);

    let q1 = probes.probe_quality(false).await.unwrap();
    assert_eq!(q1.latencies_ms.len(), 3);
    assert!(q1.download_mbps > 0.0);
    assert!(q1.upload_mbps > 0.0);

    // 4. PackageReplayManager build-id failure deduplication & retry on new build-id (`FP-059`)
    let tmp = tempfile::tempdir().unwrap();
    let mgr = PackageReplayManager::new(PathBuf::from(tmp.path()));
    let mut manifest = mgr.list_tracked().unwrap();
    manifest
        .packages
        .insert("ripgrep".into(), AptPackageEntry::default());
    manifest
        .packages
        .insert("broken-pkg".into(), AptPackageEntry::default());
    save_packages_manifest(&mgr.packages_json_path(), &manifest).unwrap();

    let img_v1 = ImageRuntimeVersions {
        build: "build-v1".into(),
        python: "3.12".into(),
        node: "20".into(),
    };
    let mut attempts = 0usize;
    let st1 = mgr
        .plan_and_record_replay(&img_v1, &[], &[], |pkg, _| {
            attempts += 1;
            if pkg == "broken-pkg" {
                Err("404 mirror".into())
            } else {
                Ok(())
            }
        })
        .unwrap();
    assert_eq!(st1.restored, vec!["ripgrep"]);
    assert_eq!(st1.failed, vec!["broken-pkg"]);
    assert_eq!(attempts, 2);

    // Same build-id -> broken-pkg MUST NOT be retried!
    let mut attempts_same = 0usize;
    let _ = mgr
        .plan_and_record_replay(&img_v1, &["ripgrep".into()], &[], |_, _| {
            attempts_same += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(attempts_same, 0);

    // New build-id -> broken-pkg IS retried once!
    let img_v2 = ImageRuntimeVersions {
        build: "build-v2".into(),
        python: "3.13".into(),
        node: "22".into(),
    };
    let mut attempts_v2 = 0usize;
    let st2 = mgr
        .plan_and_record_replay(&img_v2, &["ripgrep".into()], &[], |pkg, _| {
            attempts_v2 += 1;
            assert_eq!(pkg, "broken-pkg");
            Ok(())
        })
        .unwrap();
    assert_eq!(attempts_v2, 1);
    assert!(st2.languages.python_minor_changed);
    assert!(st2.languages.node_major_changed);
}

#[tokio::test]
async fn sandbox_binary_file_transfer_roundtrip_and_bounds() {
    let token = "binary-file-transfer-token";
    let (base, _state, _tmp) = spawn_computer_server(token).await;
    let client = reqwest::Client::new();

    // Non-UTF-8 binary payload (PK/ZIP header as in .docx/.xlsx/.pptx)
    let payload: Vec<u8> = vec![
        0x50, 0x4B, 0x03, 0x04, 0x14, 0x00, 0xFF, 0xFE, 0x00, 0x80, 0x77, 0x88,
    ];

    let put_resp = client
        .put(format!("{base}/v1/sandbox/file"))
        .bearer_auth(token)
        .query(&[("path", "/workspace/reports/Token用量报告_2026-12-26.docx")])
        .header("content-type", "application/octet-stream")
        .body(payload.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(put_resp.status(), 200);
    let put_json: Value = put_resp.json().await.unwrap();
    assert_eq!(put_json["ok"], true);
    assert_eq!(put_json["byteSize"], payload.len());

    let get_resp = client
        .get(format!("{base}/v1/sandbox/file"))
        .bearer_auth(token)
        .query(&[
            ("path", "/workspace/reports/Token用量报告_2026-12-26.docx"),
            ("maxBytes", "1024"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(get_resp.status(), 200);
    let read_back = get_resp.bytes().await.unwrap();
    assert_eq!(read_back.as_ref(), payload.as_slice());

    // Size bound enforcement -> 413
    let too_large = client
        .get(format!("{base}/v1/sandbox/file"))
        .bearer_auth(token)
        .query(&[
            ("path", "reports/Token用量报告_2026-12-26.docx"),
            ("maxBytes", "4"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(too_large.status(), 413);

    // Missing file -> 404 with JSON error
    let missing = client
        .get(format!("{base}/v1/sandbox/file"))
        .bearer_auth(token)
        .query(&[("path", "reports/does-not-exist.docx")])
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    let missing_json: Value = missing.json().await.unwrap();
    assert_eq!(missing_json["error"], "file_not_found");

    // Path traversal denied -> 400
    let trav = client
        .get(format!("{base}/v1/sandbox/file"))
        .bearer_auth(token)
        .query(&[("path", "../etc/passwd")])
        .send()
        .await
        .unwrap();
    assert_eq!(trav.status(), 400);
}

#[tokio::test]
async fn browser_tools_click_target_press_key_wait_for_and_run_code_cdp_alignment() {
    use axum::extract::ws::WebSocketUpgrade;
    use futures_util::StreamExt;
    use std::sync::{Arc, Mutex};

    let recorded: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded_ws = recorded.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ws_url = format!("ws://{addr}/devtools/browser/align-test");
    let ws_url_json = ws_url.clone();

    let app = axum::Router::new()
        .route(
            "/json/version",
            axum::routing::get(move || {
                let ws = ws_url_json.clone();
                async move { axum::Json(json!({ "webSocketDebuggerUrl": ws })) }
            }),
        )
        .route(
            "/devtools/browser/align-test",
            axum::routing::get(move |ws: WebSocketUpgrade| {
                let rec = recorded_ws.clone();
                async move {
                    ws.on_upgrade(move |mut socket| async move {
                        while let Some(Ok(axum::extract::ws::Message::Text(txt))) =
                            socket.next().await
                        {
                            let req: Value = serde_json::from_str(&txt).unwrap();
                            let id = req["id"].as_u64().unwrap();
                            let method = req["method"].as_str().unwrap_or("").to_owned();
                            let params = req.get("params").cloned().unwrap_or(Value::Null);
                            rec.lock().unwrap().push((method.clone(), params.clone()));

                            let result = match method.as_str() {
                                "Runtime.evaluate" => {
                                    let expr = params
                                        .get("expression")
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    if expr.contains("button[type=\\\"submit\\\"]") {
                                        json!({
                                            "result": {
                                                "value": {
                                                    "found": true,
                                                    "x": 420.5,
                                                    "y": 310.0,
                                                    "width": 120.0,
                                                    "height": 36.0,
                                                    "tagName": "BUTTON"
                                                }
                                            }
                                        })
                                    } else if expr.contains("#missing-btn") {
                                        json!({ "result": { "value": { "found": false } } })
                                    } else if expr.contains("const hasWant")
                                        && expr.contains("Dashboard")
                                    {
                                        json!({
                                            "result": {
                                                "value": {
                                                    "matched": true,
                                                    "url": "http://10.255.0.75/Dashboard",
                                                    "title": "Jackson-UA/Dashboard"
                                                }
                                            }
                                        })
                                    } else if expr.contains("const hasWant") {
                                        json!({
                                            "result": {
                                                "value": {
                                                    "matched": false,
                                                    "url": "http://10.255.0.75/login",
                                                    "title": "Jackson-UA/Login"
                                                }
                                            }
                                        })
                                    } else if expr.contains("return await __fn(page)") {
                                        json!({
                                            "result": {
                                                "type": "object",
                                                "value": { "title": "Jackson-UA/Main" }
                                            }
                                        })
                                    } else {
                                        json!({
                                            "result": {
                                                "value": {
                                                    "url": "http://10.255.0.75/Main",
                                                    "title": "Jackson-UA/Main"
                                                }
                                            }
                                        })
                                    }
                                }
                                _ => json!({ "ok": true }),
                            };
                            let resp = json!({ "id": id, "result": result });
                            let _ = socket
                                .send(axum::extract::ws::Message::Text(resp.to_string().into()))
                                .await;
                        }
                    })
                }
            }),
        );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let cdp = NativeCdpClient::connect_via_http(&format!("http://{addr}"))
        .await
        .unwrap();
    let exec = BrowserToolExecutor::new(&cdp);

    // 1. browser_click with CSS `target` resolves real center (420.5, 310.0) instead of (0, 0)
    let click_res = exec
        .execute(&BrowserToolRequest {
            tool: "browser_click".to_owned(),
            args: json!({ "target": "button[type=\"submit\"]", "element": "Login button" }),
        })
        .await
        .unwrap();
    assert_eq!(click_res.data["clicked"], true);
    assert_eq!(click_res.data["x"], 420.5);
    assert_eq!(click_res.data["y"], 310.0);
    assert_eq!(click_res.data["url"], "http://10.255.0.75/Main");

    // 2. browser_click on non-existent target fails explicitly instead of clicking (0, 0)
    let missing_err = exec
        .execute(&BrowserToolRequest {
            tool: "browser_click".to_owned(),
            args: json!({ "target": "#missing-btn" }),
        })
        .await
        .unwrap_err();
    assert!(missing_err.contains("browser_target_not_found"));

    // 3. browser_press_key("Enter") sends virtual key code 13 and "\r"
    let _ = exec
        .execute(&BrowserToolRequest {
            tool: "browser_press_key".to_owned(),
            args: json!({ "key": "Enter" }),
        })
        .await
        .unwrap();
    let _ = exec
        .execute(&BrowserToolRequest {
            tool: "browser_press_key".to_owned(),
            args: json!({ "key": "Control+a" }),
        })
        .await
        .unwrap();

    // 4. browser_wait_for(text) matches when page text appears and times out when absent
    let wait_ok = exec
        .execute(&BrowserToolRequest {
            tool: "browser_wait_for".to_owned(),
            args: json!({ "text": "Dashboard", "time": 2 }),
        })
        .await
        .unwrap();
    assert_eq!(wait_ok.data["matched"], true);

    let wait_err = exec
        .execute(&BrowserToolRequest {
            tool: "browser_wait_for".to_owned(),
            args: json!({ "text": "NeverAppears", "ms": 150 }),
        })
        .await
        .unwrap_err();
    assert!(wait_err.contains("browser_wait_timeout"));

    // 5. browser_run_code invokes Playwright-style `async (page) => ...` handlers
    let run_res = exec
        .execute(&BrowserToolRequest {
            tool: "browser_run_code".to_owned(),
            args: json!({ "code": "async (page) => ({ title: await page.title() })" }),
        })
        .await
        .unwrap();
    assert_eq!(run_res.data["result"]["value"]["title"], "Jackson-UA/Main");

    let calls = recorded.lock().unwrap().clone();
    assert!(calls.iter().any(|(m, p)| {
        m == "Input.dispatchMouseEvent"
            && p["type"] == "mousePressed"
            && p["x"] == 420.5
            && p["y"] == 310.0
    }));
    assert!(calls.iter().any(|(m, p)| {
        m == "Input.dispatchKeyEvent"
            && p["type"] == "keyDown"
            && p["key"] == "Enter"
            && p["windowsVirtualKeyCode"] == 13
            && p["text"] == "\r"
    }));
    assert!(calls.iter().any(|(m, p)| {
        m == "Input.dispatchKeyEvent"
            && p["type"] == "keyDown"
            && p["key"] == "a"
            && p["modifiers"] == 2
            && p["commands"] == json!(["selectAll"])
    }));

    server.abort();
}
