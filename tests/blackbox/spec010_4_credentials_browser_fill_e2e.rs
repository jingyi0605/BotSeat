//! Full-stack Spec 010.4 end-to-end blackbox verification:
//! - Spawns a REAL `botseat-daemon --role=all` child process against disposable PG17
//!   (capturing stdout + stderr to verify ZERO plaintext leakage in daemon logs)
//! - Runs a REAL `botseat-computer` (`:8790`) HTTP router wired to REAL Chromium
//!   (`chrome-headless-shell`) over native WebSocket CDP
//! - Runs a REAL local Login HTML form HTTP server (`GET /login`, `POST /login`) verifying
//!   submitted decrypted username, password, and live 6-digit RFC 6238 TOTP
//! - Drives the real `NativeAgentLoop` through:
//!   `GetCredentialProviderStatus` -> `ListCredentials` -> `RequestCredentialReadApproval`
//!   -> owner approval -> `ReadCredential` -> `browser_navigate` -> forbidden `browser_run_code`
//!   rejection -> `browser_fill_form` (zero-plaintext secure fill + submit)
//! - Supports BOTH hermetic PBKDF2+EncString Type 2 encrypted mock Vaultwarden AND live
//!   disposable `vaultwarden/server` Docker container via `BOTSEAT_LIVE_VAULTWARDEN_*` env vars
//! - Audits daemon stdout/stderr logs, LLM request transcripts, `channel_messages`, `run_items`,
//!   `events`, `context_sessions` (`modelReplayLog`), and `approval_requests` for ZERO plaintext!

use std::path::PathBuf;
use std::process::{Child as StdChild, Command as StdCommand, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Form, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_computer::{ComputerAppState, build_computer_router};
use botseat_core::enums::PluginConnectionStatus;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::PluginConnection;
use botseat_db::{PgPoolFactory, Spec010PluginRepo, run_migrations, validate_test_database_url};
use botseat_plugins::connectors::{
    BitwardenKdfParams, SymmetricKey, derive_master_key, encrypt_enc_string_type2,
    generate_totp_code, stretch_master_key,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::process::Child;
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

const LOGIN_PROMPT_PREFIX: &str = "Please sign in to ";

async fn isolated_db(prefix: &str) -> (PgPool, String) {
    let base_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must be set (run via bash scripts/test-db.sh)");
    validate_test_database_url(&base_url).unwrap();
    let admin = PgPoolFactory::connect_test(&base_url).await.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let db_name = format!("botseat_test_s0104_{prefix}_{}", &suffix[..10]);
    sqlx::query(&format!("CREATE DATABASE {db_name}"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;

    let mut u = Url::parse(&base_url).unwrap();
    u.set_path(&format!("/{db_name}"));
    let db_url = u.to_string();
    let pool = PgPoolFactory::connect_test(&db_url).await.unwrap();
    let _ = run_migrations(&pool).await.unwrap();
    (pool, db_url)
}

async fn pick_free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    l.local_addr().unwrap().port()
}

fn find_local_chromium_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("BOTSEAT_TEST_CHROMIUM_BIN") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    let home = std::env::var("HOME").ok()?;
    let pw_root = PathBuf::from(&home).join("Library/Caches/ms-playwright");
    if let Ok(entries) = std::fs::read_dir(&pw_root) {
        let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        dirs.sort();
        dirs.reverse();
        for dir in dirs {
            for rel in [
                "chrome-headless-shell-mac-arm64/chrome-headless-shell",
                "chrome-headless-shell-mac-x64/chrome-headless-shell",
                "chrome-headless-shell-linux64/chrome-headless-shell",
            ] {
                let cand = dir.join(rel);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    for bin in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
        "/usr/bin/google-chrome",
    ] {
        let p = PathBuf::from(bin);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

struct ChildGuard(StdChild);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn spawn_real_chromium_cdp(
    port: u16,
    profile_dir: &std::path::Path,
) -> Option<(ChildGuard, String)> {
    let bin = find_local_chromium_binary()?;
    let child = StdCommand::new(&bin)
        .args([
            &format!("--remote-debugging-port={port}"),
            "--headless",
            "--no-sandbox",
            "--disable-gpu",
            "--disable-dev-shm-usage",
            &format!("--user-data-dir={}", profile_dir.display()),
            "about:blank",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let guard = ChildGuard(child);
    let client = reqwest::Client::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Ok(resp) = client
            .get(format!("http://127.0.0.1:{port}/json/list"))
            .send()
            .await
            && resp.status().is_success()
            && let Ok(targets) = resp.json::<Value>().await
            && let Some(arr) = targets.as_array()
            && let Some(ws) = arr
                .iter()
                .find(|t| t.get("type").and_then(Value::as_str) == Some("page"))
                .and_then(|t| t.get("webSocketDebuggerUrl"))
                .and_then(Value::as_str)
        {
            return Some((guard, ws.to_owned()));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    None
}

async fn wait_daemon_healthy(base_url: &str, client: &reqwest::Client) {
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if let Ok(resp) = client.get(format!("{base_url}/api/v0/health")).send().await
            && resp.status().is_success()
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "botseat-daemon at {base_url} failed to become healthy within 25s"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn shutdown_daemon(mut child: Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(10), child.wait()).await;
}

fn sse_tool_call(call_id: &str, name: &str, args: &Value) -> impl IntoResponse {
    let ev1 = json!({
        "id": "chatcmpl-tc",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string()
                    }
                }]
            },
            "finish_reason": Value::Null
        }]
    });
    let ev2 = json!({
        "id": "chatcmpl-tc",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    let usage = json!({
        "id": "chatcmpl-tc",
        "object": "chat.completion.chunk",
        "choices": [],
        "usage": { "prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120 }
    });
    let sse = format!("data: {ev1}\n\ndata: {ev2}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from(sse),
    )
}

fn sse_text(text: &str) -> impl IntoResponse {
    let ev1 = json!({
        "id": "chatcmpl-txt",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": { "role": "assistant", "content": text },
            "finish_reason": Value::Null
        }]
    });
    let ev2 = json!({
        "id": "chatcmpl-txt",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    let usage = json!({
        "id": "chatcmpl-txt",
        "object": "chat.completion.chunk",
        "choices": [],
        "usage": { "prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120 }
    });
    let sse = format!("data: {ev1}\n\ndata: {ev2}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from(sse),
    )
}

#[derive(Debug, Deserialize)]
struct LoginSubmission {
    username: String,
    password: String,
    #[serde(default)]
    totp: String,
}

type LoginSubmissionStore = Arc<Mutex<Vec<(String, String, String)>>>;

#[tokio::test]
async fn bot_searches_approves_decrypts_and_secure_fills_real_browser_login_with_zero_plaintext_leak()
 {
    let (pool, db_url) = isolated_db("e2e").await;
    let tmp = TempDir::new().unwrap();

    // 1. Start real local login HTML form server
    let received_logins: LoginSubmissionStore = Arc::new(Mutex::new(Vec::new()));
    let rl_state = Arc::clone(&received_logins);
    let login_app = Router::new()
        .route(
            "/login",
            get(|| async {
                Html(
                    r#"<!doctype html>
<html><head><title>Portal Sign In</title></head>
<body>
  <form id="login-form" method="POST" action="/login">
    <label for="username">Username</label>
    <input id="username" name="username" type="text" />
    <label for="password">Password</label>
    <input id="password" name="password" type="password" />
    <label for="totp">Verification Code</label>
    <input id="totp" name="totp" type="text" />
    <button type="submit">Sign In</button>
  </form>
</body></html>"#,
                )
            })
            .post(
                move |State(store): State<LoginSubmissionStore>,
                      Form(form): Form<LoginSubmission>| async move {
                    store
                        .lock()
                        .await
                        .push((form.username, form.password, form.totp));
                    Html("<html><head><title>Dashboard</title></head><body><h1>Signed In Successfully</h1></body></html>")
                },
            ),
        )
        .with_state(rl_state);
    let login_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let login_addr = login_listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(login_listener, login_app).await.unwrap() });
    let login_url = format!("http://127.0.0.1:{}/login", login_addr.port());

    // 2. Configure Vaultwarden target: either live disposable Docker Vaultwarden (via env) OR
    //    real PBKDF2+HKDF+EncString Type 2 encrypted mock Vaultwarden!
    let is_live_vaultwarden = std::env::var("BOTSEAT_LIVE_VAULTWARDEN_URL").is_ok();
    let (
        bw_url,
        bw_email,
        bw_client_id,
        bw_client_secret,
        bw_master_pw,
        expected_user,
        expected_pass,
        expected_totp_seed,
    ) = if let Ok(live_url) = std::env::var("BOTSEAT_LIVE_VAULTWARDEN_URL") {
        (
            live_url,
            std::env::var("BOTSEAT_LIVE_VAULTWARDEN_EMAIL").unwrap(),
            std::env::var("BOTSEAT_LIVE_VAULTWARDEN_CLIENT_ID").unwrap(),
            std::env::var("BOTSEAT_LIVE_VAULTWARDEN_CLIENT_SECRET").unwrap(),
            std::env::var("BOTSEAT_LIVE_VAULTWARDEN_MASTER_PASSWORD").unwrap(),
            std::env::var("BOTSEAT_LIVE_VAULTWARDEN_SECRET_USER").unwrap(),
            std::env::var("BOTSEAT_LIVE_VAULTWARDEN_SECRET_PASS").unwrap(),
            std::env::var("BOTSEAT_LIVE_VAULTWARDEN_TOTP_SEED").unwrap(),
        )
    } else {
        let email = "live-vault@example.test".to_owned();
        let master = "MasterVault!Pass#2026".to_owned();
        let secret_user = "alice-real-browser-user".to_owned();
        let secret_pass = "UltraSecret!BrowserFill#9988".to_owned();
        let totp_seed = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ".to_owned();

        let mk = derive_master_key(
            &master,
            &email,
            BitwardenKdfParams::Pbkdf2Sha256 { iterations: 2000 },
        )
        .unwrap();
        let stretched = stretch_master_key(&mk).unwrap();
        let user_key = SymmetricKey {
            enc_key: [0x21u8; 32],
            mac_key: Some([0x32u8; 32]),
        };
        let mut raw_uk = [0u8; 64];
        raw_uk[..32].copy_from_slice(&user_key.enc_key);
        raw_uk[32..].copy_from_slice(user_key.mac_key.as_ref().unwrap());
        let protected_key = encrypt_enc_string_type2(&stretched, &raw_uk).unwrap();

        let enc_name = encrypt_enc_string_type2(&user_key, b"Local Test Portal").unwrap();
        let enc_uri = encrypt_enc_string_type2(&user_key, login_url.as_bytes()).unwrap();
        let enc_user = encrypt_enc_string_type2(&user_key, secret_user.as_bytes()).unwrap();
        let enc_pass = encrypt_enc_string_type2(&user_key, secret_pass.as_bytes()).unwrap();
        let enc_totp = encrypt_enc_string_type2(&user_key, totp_seed.as_bytes()).unwrap();

        let pk1 = protected_key.clone();
        let pk2 = protected_key.clone();
        let em_sync = email.clone();
        let mock_vw = Router::new()
            .route(
                "/identity/connect/token",
                post(move || {
                    let k = pk1.clone();
                    async move {
                        Json(json!({
                            "access_token": "vw-e2e-token-1",
                            "Kdf": 0,
                            "KdfIterations": 2000,
                            "Key": k
                        }))
                    }
                }),
            )
            .route(
                "/api/sync",
                get(move || {
                    let k = pk2.clone();
                    let e = em_sync.clone();
                    let n = enc_name.clone();
                    let u = enc_uri.clone();
                    async move {
                        Json(json!({
                            "profile": { "email": e, "key": k },
                            "ciphers": [{
                                "id": "vw-cipher-login-1",
                                "type": 1,
                                "name": n,
                                "login": { "uris": [{ "uri": u }] }
                            }]
                        }))
                    }
                }),
            )
            .route(
                "/api/ciphers/vw-cipher-login-1",
                get(move || {
                    let u = enc_user.clone();
                    let p = enc_pass.clone();
                    let t = enc_totp.clone();
                    async move {
                        Json(json!({
                            "id": "vw-cipher-login-1",
                            "type": 1,
                            "login": {
                                "username": u,
                                "password": p,
                                "totp": t
                            }
                        }))
                    }
                }),
            );
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, mock_vw).await.unwrap() });
        (
            format!("http://{a}"),
            email,
            "user.e2e".to_owned(),
            "client-secret-e2e".to_owned(),
            master,
            secret_user,
            secret_pass,
            totp_seed,
        )
    };

    // 3. Start real `botseat-computer` :8790 HTTP server + real Chromium headless shell
    let comp_token = "computer-secret-token-0104".to_owned();
    let comp_state = ComputerAppState::initialize(
        comp_token.clone(),
        tmp.path().join("workspace"),
        tmp.path().join("comp-state"),
        tmp.path().join("box-store"),
    )
    .unwrap();
    let chrome_port = pick_free_port().await;
    let (_chrome_guard, chrome_ws) =
        spawn_real_chromium_cdp(chrome_port, &tmp.path().join("chrome-profile"))
            .await
            .expect("Real Chromium (`chrome-headless-shell` or Chrome) is required for Spec 010.4 real browser E2E");
    let comp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let comp_addr = comp_listener.local_addr().unwrap();
    let comp_router = build_computer_router(comp_state.clone());
    tokio::spawn(async move { axum::serve(comp_listener, comp_router).await.unwrap() });
    let comp_base_url = format!("http://{comp_addr}");

    // 4. Start deterministic mock OpenAI server driving the REAL `NativeAgentLoop`
    let daemon_port = pick_free_port().await;
    let daemon_base = format!("http://127.0.0.1:{daemon_port}");
    let step_counter = Arc::new(AtomicUsize::new(0));
    let captured_llm_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sc = Arc::clone(&step_counter);
    let cap = Arc::clone(&captured_llm_bodies);
    let http_approve = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let srv_url_for_llm = daemon_base.clone();
    let login_url_for_llm = login_url.clone();

    let mock_llm = Router::new().route(
        "/v1/chat/completions",
        post(move |body: String| {
            let sc = Arc::clone(&sc);
            let cap = Arc::clone(&cap);
            let http_approve = http_approve.clone();
            let srv_url = srv_url_for_llm.clone();
            let login_url = login_url_for_llm.clone();
            async move {
                let parsed: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
                let has_call_tool = parsed["tools"].as_array().is_some_and(|arr| {
                    arr.iter()
                        .any(|t| t["function"]["name"].as_str() == Some("CallTool"))
                });
                if !has_call_tool || !body.contains(LOGIN_PROMPT_PREFIX) {
                    return sse_text("Hello! Ready to help.").into_response();
                }
                cap.lock().await.push(body.clone());
                let last_tool_content = parsed
                    .get("messages")
                    .and_then(Value::as_array)
                    .and_then(|msgs| {
                        msgs.iter()
                            .rev()
                            .find(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
                            .and_then(|m| m.get("content"))
                            .and_then(Value::as_str)
                    })
                    .unwrap_or("")
                    .to_owned();

                let step = sc.fetch_add(1, Ordering::SeqCst);
                match step {
                    0 => sse_tool_call(
                        "call_status",
                        "CallTool",
                        &json!({
                            "namespace": "builtin",
                            "toolName": "GetCredentialProviderStatus",
                            "arguments": {}
                        }),
                    )
                    .into_response(),
                    1 => {
                        let st_json: Value =
                            serde_json::from_str(&last_tool_content).unwrap_or_else(|_| json!({}));
                        assert_eq!(
                            st_json["connected"], true,
                            "Expected connected credential provider; got {last_tool_content}"
                        );
                        sse_tool_call(
                            "call_list_creds",
                            "CallTool",
                            &json!({
                                "namespace": "builtin",
                                "toolName": "ListCredentials",
                                "arguments": { "site": login_url }
                            }),
                        )
                        .into_response()
                    }
                    2 => {
                        let list_json: Value =
                            serde_json::from_str(&last_tool_content).unwrap_or_else(|_| json!({}));
                        let item = &list_json["items"][0];
                        let item_id = item["itemId"].as_str().unwrap_or("");
                        let item_title = item["title"].as_str().unwrap_or("Portal");
                        let conn_id = item["connectionId"].as_str().unwrap_or("");
                        assert!(!item_id.is_empty(), "ListCredentials returned no items: {last_tool_content}");
                        sse_tool_call(
                            "call_req_approval",
                            "CallTool",
                            &json!({
                                "namespace": "builtin",
                                "toolName": "RequestCredentialReadApproval",
                                "arguments": {
                                    "connectionId": conn_id,
                                    "itemId": item_id,
                                    "itemTitle": item_title,
                                    "targetHostname": "127.0.0.1",
                                    "fields": ["username", "password", "totp"]
                                }
                            }),
                        )
                        .into_response()
                    }
                    3 => {
                        let req_json: Value =
                            serde_json::from_str(&last_tool_content).unwrap_or_else(|_| json!({}));
                        let approval_id = req_json["approvalId"].as_str().unwrap().to_owned();
                        let appr = http_approve
                            .post(format!("{srv_url}/api/v0/approvals/{approval_id}/approve"))
                            .send()
                            .await
                            .unwrap();
                        assert_eq!(appr.status(), StatusCode::OK);

                        let first_list = parsed["messages"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|m| {
                                m.get("tool_call_id").and_then(Value::as_str)
                                    == Some("call_list_creds")
                            })
                            .and_then(|m| m.get("content"))
                            .and_then(Value::as_str)
                            .unwrap();
                        let lj: Value = serde_json::from_str(first_list).unwrap();
                        let item_id = lj["items"][0]["itemId"].as_str().unwrap();
                        let conn_id = lj["items"][0]["connectionId"].as_str().unwrap();

                        sse_tool_call(
                            "call_read_cred",
                            "CallTool",
                            &json!({
                                "namespace": "builtin",
                                "toolName": "ReadCredential",
                                "arguments": {
                                    "connectionId": conn_id,
                                    "itemId": item_id,
                                    "approvalId": approval_id,
                                    "fields": ["username", "password", "totp"]
                                }
                            }),
                        )
                        .into_response()
                    }
                    4 => sse_tool_call(
                        "call_nav",
                        "CallTool",
                        &json!({
                            "namespace": "browser",
                            "toolName": "browser_navigate",
                            "arguments": { "url": login_url }
                        }),
                    )
                    .into_response(),
                    5 => {
                        let read_content = parsed["messages"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|m| {
                                m.get("tool_call_id").and_then(Value::as_str)
                                    == Some("call_read_cred")
                            })
                            .and_then(|m| m.get("content"))
                            .and_then(Value::as_str)
                            .unwrap();
                        let rj: Value = serde_json::from_str(read_content).unwrap();
                        let pass_ref = rj["references"]["password"]["browserReference"]
                            .as_str()
                            .unwrap();
                        // Attempt forbidden exfiltration via browser_run_code — MUST be rejected!
                        sse_tool_call(
                            "call_forbidden_code",
                            "CallTool",
                            &json!({
                                "namespace": "browser",
                                "toolName": "browser_run_code",
                                "arguments": { "code": format!("console.log('{pass_ref}')") }
                            }),
                        )
                        .into_response()
                    }
                    6 => {
                        assert!(
                            last_tool_content.contains("credential_reference_forbidden"),
                            "browser_run_code MUST reject credential references; got: {last_tool_content}"
                        );
                        let read_content = parsed["messages"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .find(|m| {
                                m.get("tool_call_id").and_then(Value::as_str)
                                    == Some("call_read_cred")
                            })
                            .and_then(|m| m.get("content"))
                            .and_then(Value::as_str)
                            .unwrap();
                        let rj: Value = serde_json::from_str(read_content).unwrap();
                        let user_ref = rj["references"]["username"]["browserReference"]
                            .as_str()
                            .unwrap();
                        let pass_ref = rj["references"]["password"]["browserReference"]
                            .as_str()
                            .unwrap();
                        let totp_ref = rj["references"]["totp"]["browserReference"]
                            .as_str()
                            .unwrap();
                        sse_tool_call(
                            "call_fill_form",
                            "CallTool",
                            &json!({
                                "namespace": "browser",
                                "toolName": "browser_fill_form",
                                "arguments": {
                                    "fields": [
                                        { "selector": "#username", "value": user_ref },
                                        { "selector": "#password", "value": pass_ref },
                                        { "selector": "#totp", "value": totp_ref }
                                    ],
                                    "submit": true
                                }
                            }),
                        )
                        .into_response()
                    }
                    _ => sse_text("Signed in using your approved Bitwarden login.").into_response(),
                }
            }
        }),
    );
    let llm_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm_addr = llm_listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(llm_listener, mock_llm).await.unwrap() });

    // 5. Spawn REAL `botseat-daemon --role=all` child process with piped stdout/stderr!
    let auth_secret_str = "spec0104-e2e-auth-secret-32-bytes!!";
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_botseat-daemon"))
        .arg("--role=all")
        .env("DATABASE_URL", &db_url)
        .env("BOTSEAT_SERVER_HOST", "127.0.0.1")
        .env("BOTSEAT_PORT", daemon_port.to_string())
        .env("BOTSEAT_AUTH_MODE", "disabled")
        .env("BOTSEAT_SERVER_KIND", "personal")
        .env("BOTSEAT_SANDBOX_PROVIDER", "docker")
        .env("BOTSEAT_COMPUTER_URL", &comp_base_url)
        .env("BOTSEAT_COMPUTER_CONTROL_TOKEN", &comp_token)
        .env("BOTSEAT_ASSET_DIR", tmp.path().join("assets"))
        .env("BOTSEAT_AUTH_SECRET", auth_secret_str)
        .env("RUST_LOG", "info")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn botseat-daemon");

    let daemon_logs = Arc::new(Mutex::new(String::new()));
    if let Some(mut stdout) = child.stdout.take() {
        let log_buf = Arc::clone(&daemon_logs);
        tokio::spawn(async move {
            let mut s = String::new();
            let _ = stdout.read_to_string(&mut s).await;
            log_buf.lock().await.push_str(&s);
        });
    }
    if let Some(mut stderr) = child.stderr.take() {
        let log_buf = Arc::clone(&daemon_logs);
        tokio::spawn(async move {
            let mut s = String::new();
            let _ = stderr.read_to_string(&mut s).await;
            log_buf.lock().await.push_str(&s);
        });
    }

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap();
    wait_daemon_healthy(&daemon_base, &http).await;

    // Configure personal mock LLM provider
    let add_prov = http
        .post(format!("{daemon_base}/api/v0/inference-providers"))
        .json(&json!({
            "name": "MockE2E",
            "apiFormat": "openai-completions",
            "baseUrl": format!("http://{llm_addr}/v1"),
            "apiKey": "sk-mock-e2e"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(add_prov.status(), StatusCode::CREATED);
    let prov_json: Value = add_prov.json().await.unwrap();
    let prov_id = prov_json["provider"]["id"]
        .as_str()
        .or_else(|| prov_json["id"].as_str())
        .unwrap();
    let set_def = http
        .patch(format!("{daemon_base}/api/v0/server-settings/inference"))
        .json(&json!({
            "providerId": prov_id,
            "modelId": "mock-gpt",
            "reasoning": "off"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(set_def.status(), StatusCode::OK);

    // Create Bot & get its DM channel
    let bot_resp = http
        .post(format!("{daemon_base}/api/v0/bots"))
        .json(&json!({
            "name": "VaultLoginBot",
            "description": "Real browser credential login bot",
            "environmentMode": "shared"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bot_resp.status(), StatusCode::CREATED);
    let bot_json: Value = bot_resp.json().await.unwrap();
    let bot_id = bot_json["bot"]["id"].as_str().unwrap().to_owned();
    let dm_channel_id = bot_json["dmChannelId"].as_str().unwrap().to_owned();
    let owner_id = bot_json["bot"]["owner_user_id"]
        .as_str()
        .or_else(|| bot_json["bot"]["ownerUserId"].as_str())
        .unwrap_or("local-owner")
        .to_owned();

    // Register real Chromium CDP WebSocket URL for this bot on `botseat-computer`
    comp_state
        .browser_runtime
        .register_external_cdp_url(bot_id.clone(), chrome_ws, chrome_port)
        .await;

    // Configure Bitwarden connection in PG17 and verify live against Vaultwarden!
    let plugin_repo = Spec010PluginRepo::new(pool.clone());
    let bw_conn_id = new_uuid_v7();
    let now = Utc::now();
    plugin_repo
        .insert_connection(&PluginConnection {
            id: bw_conn_id,
            plugin_key: "bitwarden".to_owned(),
            account_label: if is_live_vaultwarden {
                "Disposable Live Vaultwarden".to_owned()
            } else {
                "Encrypted Mock Vaultwarden".to_owned()
            },
            status: PluginConnectionStatus::NeedsAuth,
            config: json!({
                "ownerUserId": owner_id,
                "values": {
                    "BW_SERVER_URL": bw_url,
                    "BW_EMAIL": bw_email,
                    "BW_ALLOW_LOCAL_TEST_HTTP": true
                }
            }),
            secrets_enc: None,
            device_link_state: None,
            poll_lease_owner: None,
            poll_lease_expires_at: None,
            last_error: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    plugin_repo
        .set_connection_secrets(
            bw_conn_id,
            auth_secret_str.as_bytes(),
            &json!({
                "BW_CLIENT_ID": bw_client_id,
                "BW_CLIENT_SECRET": bw_client_secret,
                "BW_MASTER_PASSWORD": bw_master_pw
            }),
        )
        .await
        .unwrap();

    let test_conn = http
        .post(format!(
            "{daemon_base}/api/v0/plugin-connections/{bw_conn_id}/test"
        ))
        .send()
        .await
        .unwrap();
    let test_st = test_conn.status();
    let test_txt = test_conn.text().await.unwrap();
    assert_eq!(
        test_st,
        StatusCode::OK,
        "Bitwarden verify failed: {test_txt}"
    );

    // 6. Send user message to DM channel -> real daemon worker runs the full turn!
    let send_msg = http
        .post(format!(
            "{daemon_base}/api/v0/channels/{dm_channel_id}/messages"
        ))
        .json(&json!({ "content": format!("Please sign in to {login_url}") }))
        .send()
        .await
        .unwrap();
    assert!(
        send_msg.status() == StatusCode::ACCEPTED || send_msg.status() == StatusCode::CREATED,
        "unexpected message status: {}",
        send_msg.status()
    );

    // Wait for the real Chromium login submission AND bot's final reply
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut final_reply_seen = false;
    while Instant::now() < deadline {
        let ch: Value = http
            .get(format!("{daemon_base}/api/v0/channels/{dm_channel_id}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if ch["messages"].as_array().is_some_and(|msgs| {
            msgs.iter().any(|m| {
                m["content"]
                    .as_str()
                    .is_some_and(|c| c.contains("Signed in using your approved Bitwarden login."))
            })
        }) {
            final_reply_seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    shutdown_daemon(child).await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let logs_dump = daemon_logs.lock().await.clone();
    assert!(
        final_reply_seen,
        "Bot did not finish sign-in turn within 45s. Daemon logs:\n{logs_dump}"
    );

    // 7. ASSERTIONS:
    // (a) Real Chromium browser submitted the REAL decrypted username, password, AND valid 6-digit TOTP!
    let submissions = received_logins.lock().await.clone();
    assert_eq!(
        submissions.len(),
        1,
        "Expected real Chromium browser to submit the login form once; got {submissions:?}"
    );
    let (sub_user, sub_pass, sub_totp) = &submissions[0];
    assert_eq!(sub_user, &expected_user);
    assert_eq!(sub_pass, &expected_pass);
    let now_totp = generate_totp_code(&expected_totp_seed).unwrap();
    let prev_totp = botseat_plugins::connectors::generate_totp_code_at(
        &expected_totp_seed,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .saturating_sub(30),
    )
    .unwrap();
    assert!(
        sub_totp == &now_totp || sub_totp == &prev_totp,
        "Submitted TOTP '{sub_totp}' did not match expected '{now_totp}' (or previous window '{prev_totp}')"
    );

    // (b) ZERO PLAINTEXT LEAKAGE AUDIT across daemon logs, LLM transcript, channel_messages,
    //     run_items, events, context_sessions (modelReplayLog), and approval_requests!
    let llm_dump = captured_llm_bodies.lock().await.join("\n");
    let msgs_dump: Vec<String> = sqlx::query_scalar(
        "SELECT content || ' ' || COALESCE(metadata::text, '') FROM channel_messages",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let run_items_dump: Vec<String> =
        sqlx::query_scalar("SELECT COALESCE(payload::text, '') FROM run_items")
            .fetch_all(&pool)
            .await
            .unwrap();
    let events_dump: Vec<String> =
        sqlx::query_scalar("SELECT COALESCE(payload::text, '') FROM events")
            .fetch_all(&pool)
            .await
            .unwrap();
    let sessions_dump: Vec<String> =
        sqlx::query_scalar("SELECT COALESCE(prompt_snapshot::text, '') FROM context_sessions")
            .fetch_all(&pool)
            .await
            .unwrap();
    let approvals_dump: Vec<String> = sqlx::query_scalar(
        "SELECT COALESCE(request_payload::text, '') || ' ' || COALESCE(decision_payload::text, '') FROM approval_requests",
    )
    .fetch_all(&pool)
    .await
    .unwrap();

    let surfaces: [(&str, String); 7] = [
        ("daemon_stdout_stderr_logs", logs_dump),
        ("llm_transcript", llm_dump),
        ("channel_messages", msgs_dump.join("\n")),
        ("run_items", run_items_dump.join("\n")),
        ("events", events_dump.join("\n")),
        ("context_sessions_modelReplayLog", sessions_dump.join("\n")),
        ("approval_requests", approvals_dump.join("\n")),
    ];

    for (surface_name, text) in &surfaces {
        for secret in [
            expected_user.as_str(),
            expected_pass.as_str(),
            sub_totp.as_str(),
            bw_master_pw.as_str(),
            bw_client_secret.as_str(),
        ] {
            assert!(
                !text.contains(secret),
                "SECURITY VIOLATION: secret leaked into {surface_name}!"
            );
        }
    }
}
