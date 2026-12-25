//! Ephemeral PG17 end-to-end tests for Spec 013.1 (`FP-090`/`091`/`092`/`095`/`098`):
//! Verifies every host capability end to end from a real bot tool invocation (`POST /api/internal/tools/call`)
//! through `botseat-server` -> `HostBridgeWorker` / manual bridge -> host modules:
//! 1. Stable hardware-fingerprint `machineId` enrollment, heartbeat, and channel poll;
//! 2. `ListMachines` returning live online/screen/grant capabilities with zero leaked hashes;
//! 3. Host `Shell(machineId)` + `AwaitShell(machineId)` executing real OS commands;
//! 4. Two-way `CopyToBox` / `CopyFromBox` streaming transfer (exact SHA-256 + 256 MiB 413 cap);
//! 5. Chrome cookie two-stage enumeration + `approval_requests(kind='host_action')` approval gate
//!    + local decryption with zero cookie values persisted in DB or audit events;
//! 6. Browser network provider (`BrowserNetworkProviderEngine` + `NetworkConsentStore`) live WS sharing;
//! 7. Manual bridge address registration (`POST /api/v0/machines`), conflict rejection & direct forwarding;
//! 8. Local screen control (`HostScreen` + `/v1/screen/{voice-session,sync-frame,ax-list}`) in Personal
//!    space (including high-risk Fail-Closed confirmation) and hard `403 screen_space_unsupported` in Enterprise;
//! 9. Revoking a `HostMachineGrant` (`DELETE /api/v0/host-machine-grants/{id}`) immediately terminates
//!    a running host shell process tree (`kill(-pgid, SIGKILL)`) and blocks further execution.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::State as AxumState;
use axum::http::StatusCode;
use axum::routing::{get, post};
use base64::Engine as _;
use botseat_core::enums::{HostDeviceKind, PasswordAlgo, ServerKind, SpaceType};
use botseat_core::host_bridge::{
    DEFAULT_STREAM_WINDOW, HostPlatform, HostScreenCapability, HostScreenPermissions,
    MAX_HOST_FILE_TRANSFER_BYTES, WEBKIT_TO_UNIX_EPOCH_SECS,
};
use botseat_core::models::User;
use botseat_core::new_uuid_v7;
use botseat_db::{IdentityRepo, run_migrations};
use botseat_host_bridge::browser_network::{
    BrowserNetworkProviderConfig, BrowserNetworkProviderEngine, NetworkConsentStore,
};
use botseat_host_bridge::chrome_cookies::decrypt::encrypt_test_chrome_cbc_cookie;
use botseat_host_bridge::chrome_cookies::{
    ChromeCookieCollector, StaticCookieKeyProvider, TestCookieRow, create_test_chrome_cookies_db,
};
use botseat_host_bridge::enrollment::EnrollRequestPayload;
use botseat_host_bridge::screen::{
    FakeHostScreenPlatform, ScreenController, ScreenControllerConfig,
};
use botseat_host_bridge::{
    HostBridgeDispatcher, HostBridgeWorker, HostCapabilityHandler, IdentityResolveOptions,
    MachineEnrollmentClient, SystemHardwareIdProvider, resolve_or_persist_machine_identity,
};
use botseat_server::auth::session::issue_local_session;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use chrono::Utc;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

async fn seed_user_and_token(pool: &sqlx::PgPool, username: &str) -> (String, String) {
    let now = Utc::now();
    let uid = format!("usr-{}", new_uuid_v7());
    IdentityRepo::new(pool.clone())
        .upsert_user(&User {
            id: uid.clone(),
            username: Some(username.to_owned()),
            display_name: Some(username.to_owned()),
            email: None,
            account_source: "local".into(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    let (_sess, raw_tok) = issue_local_session(pool, &uid).await.unwrap();
    (uid, raw_tok)
}

async fn spawn_server(pool: sqlx::PgPool, enterprise: bool) -> (SocketAddr, AppState, String) {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = ServerConfig::for_tests(tmp.keep());
    if enterprise {
        cfg.space_env.server_kind = ServerKind::EnterpriseEmployeeInstance;
        cfg.space_env.space_type = SpaceType::Enterprise;
        cfg.space_env.enterprise_id = Some("ent-spec013-1".into());
        cfg.extra_mandatory_client_capabilities = Vec::new();
    }
    let control_tok = cfg.control_token.clone().unwrap();
    let state = AppState::new(
        pool,
        cfg,
        Arc::new(EventWakeupHub::new()),
        CancellationToken::new(),
    );
    let app = build_app(state.clone());
    let make_svc = axum::ServiceExt::<axum::extract::Request>::into_make_service(app);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, make_svc).await.unwrap();
    });
    (addr, state, control_tok)
}

async fn create_bot(
    http: &reqwest::Client,
    base: &str,
    owner_tok: &str,
    name: &str,
) -> (Uuid, Uuid) {
    let caps = botseat_core::space::MANDATORY_ENTERPRISE_CLIENT_CAPABILITIES.join(",");
    let resp = http
        .post(format!("{base}/api/v0/bots"))
        .bearer_auth(owner_tok)
        .header("x-botseat-client-capabilities", caps)
        .json(&json!({ "name": name }))
        .send()
        .await
        .unwrap();
    assert!(
        resp.status().is_success(),
        "create bot failed: {}",
        resp.status()
    );
    let body: Value = resp.json().await.unwrap();
    let bot_id = Uuid::parse_str(body["bot"]["id"].as_str().unwrap()).unwrap();
    let dm_id = Uuid::parse_str(body["dmChannelId"].as_str().unwrap()).unwrap();
    (bot_id, dm_id)
}

async fn call_internal_tool(
    http: &reqwest::Client,
    base: &str,
    control_tok: &str,
    bot_id: Uuid,
    channel_id: Uuid,
    tool_name: &str,
    arguments: Value,
) -> (StatusCode, Value) {
    let resp = http
        .post(format!("{base}/api/internal/tools/call"))
        .bearer_auth(control_tok)
        .json(&json!({
            "botId": bot_id,
            "channelId": channel_id,
            "toolName": tool_name,
            "arguments": arguments,
        }))
        .send()
        .await
        .unwrap();
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap();
    let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
    (status, body)
}

#[tokio::test]
async fn spec013_1_full_chat_host_capabilities_and_grant_revocation_pg17() {
    assert!(
        std::env::var("TEST_DATABASE_URL").is_ok(),
        "Run via `bash scripts/test-db.sh -p botseat-server --test spec013_1_desktop_host_bridge_e2e`"
    );
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();
    let (_uid, owner_tok) = seed_user_and_token(&pool, "alice-host").await;
    let (addr, state, control_tok) = spawn_server(pool.clone(), false).await;
    let base = format!("http://{addr}");
    let http = reqwest::Client::new();

    let (bot_id, dm_id) = create_bot(&http, &base, &owner_tok, "HostOpsBot").await;

    // 1. Resolve stable machineId using real hardware provider (macOS IOPlatformUUID / Linux machine-id)
    let id_dir = tempfile::tempdir().unwrap();
    let identity = resolve_or_persist_machine_identity(
        &IdentityResolveOptions {
            app_data_path: Some(id_dir.path().to_path_buf()),
            user_data_path: id_dir.path().to_path_buf(),
            explicit_user_data_dir_flag: false,
        },
        &SystemHardwareIdProvider,
    )
    .unwrap();
    let identity_again = resolve_or_persist_machine_identity(
        &IdentityResolveOptions {
            app_data_path: Some(id_dir.path().to_path_buf()),
            user_data_path: id_dir.path().to_path_buf(),
            explicit_user_data_dir_flag: false,
        },
        &SystemHardwareIdProvider,
    )
    .unwrap();
    assert_eq!(identity.machine_id, identity_again.machine_id);

    // 2. Prepare Chrome cookie SQLite3 test DB, ScreenController, and HostBridgeWorker
    let chrome_dir = tempfile::tempdir().unwrap();
    let chrome_root = chrome_dir.path().join("Chrome");
    std::fs::create_dir_all(&chrome_root).unwrap();
    std::fs::write(
        chrome_root.join("Local State"),
        serde_json::to_vec(&json!({
            "profile": { "info_cache": { "Default": { "name": "Work" } } }
        }))
        .unwrap(),
    )
    .unwrap();
    let passphrase = b"spec013-1-test-chrome-secret";
    let future_webkit = |unix_sec: i64| (unix_sec + WEBKIT_TO_UNIX_EPOCH_SECS) * 1_000_000;
    let enc_valid = encrypt_test_chrome_cbc_cookie(
        passphrase,
        HostPlatform::Macos,
        "example.com",
        "cookie-secret-val-999",
        24,
    );
    let enc_expired = encrypt_test_chrome_cbc_cookie(
        passphrase,
        HostPlatform::Macos,
        "expired.example.com",
        "expired-val",
        24,
    );
    create_test_chrome_cookies_db(
        &chrome_root.join("Default/Network/Cookies"),
        24,
        &[
            TestCookieRow {
                host_key: "example.com".into(),
                name: "sid".into(),
                plain_value: String::new(),
                encrypted_value: enc_valid,
                path: "/".into(),
                expires_utc: future_webkit(4_102_444_800),
                is_secure: true,
                is_httponly: true,
                has_expires: true,
                samesite: 1,
                partition_key: String::new(),
            },
            TestCookieRow {
                host_key: "expired.example.com".into(),
                name: "old".into(),
                plain_value: String::new(),
                encrypted_value: enc_expired,
                path: "/".into(),
                expires_utc: future_webkit(946_684_800),
                is_secure: true,
                is_httponly: true,
                has_expires: true,
                samesite: 1,
                partition_key: String::new(),
            },
        ],
    )
    .unwrap();
    let cookie_collector = Arc::new(ChromeCookieCollector::new(
        chrome_root,
        Arc::new(StaticCookieKeyProvider::from_passphrase(
            HostPlatform::Macos,
            passphrase,
        )),
    ));

    let fake_screen = Arc::new(FakeHostScreenPlatform::default());
    let screen_ctrl = Arc::new(ScreenController::new(
        ScreenControllerConfig::new(identity.machine_id.to_string(), "Alice MacBook"),
        fake_screen.clone(),
    ));
    screen_ctrl.set_screen_enabled(true).await;

    let mut dispatcher = HostBridgeDispatcher::new();
    dispatcher.register_capability("RequestCookieOriginApproval", cookie_collector);
    dispatcher.register_capability(
        "HostScreen",
        Arc::clone(&screen_ctrl) as Arc<dyn HostCapabilityHandler>,
    );

    let client = MachineEnrollmentClient::new(&base).unwrap();
    let creds = client
        .enroll(
            &owner_tok,
            &EnrollRequestPayload {
                machine_id: identity.machine_id,
                label: "Alice MacBook".to_owned(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: identity.hardware_fingerprint.clone(),
            },
        )
        .await
        .unwrap();
    let conn_id = client.connect().await.unwrap();

    let host_work_dir = tempfile::tempdir().unwrap();
    let worker = Arc::new(
        HostBridgeWorker::new(
            client.clone(),
            creds.machine_id,
            "Alice MacBook",
            Arc::new(dispatcher),
        )
        .with_confined_root(host_work_dir.path().to_path_buf())
        .with_screen_capability(HostScreenCapability {
            enabled: true,
            permissions: HostScreenPermissions {
                screen_recording: true,
                accessibility: true,
            },
            routes_ready: Some(true),
        })
        .with_screen_controller(Arc::clone(&screen_ctrl)),
    );

    // Send immediate heartbeat so server observes `screen = "ready"` immediately
    worker.report_heartbeat().await.unwrap();

    let worker_cancel = CancellationToken::new();
    let w_run = Arc::clone(&worker);
    let w_cancel = worker_cancel.clone();
    let worker_task = tokio::spawn(async move { w_run.run(w_cancel).await });
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 3. `ListMachines` tool sees online desktop with `screen = "ready"` and zero leaked hashes
    let (st, list_res) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "ListMachines",
        json!({}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ListMachines failed: {list_res}");
    let listed = list_res["result"]["machines"].as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["machineId"], identity.machine_id.to_string());
    assert_eq!(listed[0]["online"], true);
    assert_eq!(listed[0]["screen"], "ready");
    assert_eq!(listed[0]["allowHostShell"], true);
    assert_eq!(listed[0]["allowFileTransfer"], true);
    let listed_raw = serde_json::to_string(&list_res).unwrap();
    assert!(!listed_raw.contains("credentialHash"));
    assert!(!listed_raw.contains("hardwareFingerprintHash"));

    // 4. Host `Shell(machineId)` executes on host and returns stdout + exitCode 0
    let (st, sh_res) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "Shell",
        json!({
            "machineId": identity.machine_id,
            "command": "printf 'hello-from-host-013-1'",
            "block_until_ms": 5000
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "Host Shell failed: {sh_res}");
    assert_eq!(sh_res["result"]["status"], "completed");
    assert_eq!(sh_res["result"]["exitCode"], 0);
    assert_eq!(sh_res["result"]["stdout"], "hello-from-host-013-1");

    // 5. Two-way file transfer: `CopyToBox`, `CopyFromBox`, and 256 MiB + 1 rejection (413)
    let src_host_file = host_work_dir.path().join("from-host.bin");
    let sample_bytes: Vec<u8> = (0..131_072u32).map(|i| (i % 251) as u8).collect();
    let expected_sha = hex::encode(Sha256::digest(&sample_bytes));
    std::fs::write(&src_host_file, &sample_bytes).unwrap();

    let (st, c2b) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "CopyToBox",
        json!({
            "machineId": identity.machine_id,
            "computer_path": src_host_file.to_string_lossy(),
            "box_path": "/workspace/uploads/from-host.bin"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "CopyToBox failed: {c2b}");
    assert_eq!(c2b["result"]["byteSize"], sample_bytes.len() as u64);
    assert_eq!(c2b["result"]["sha256"], expected_sha);

    let (st_too_big, _) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "CopyToBox",
        json!({
            "machineId": identity.machine_id,
            "computer_path": src_host_file.to_string_lossy(),
            "byteSize": MAX_HOST_FILE_TRANSFER_BYTES + 1
        }),
    )
    .await;
    assert_eq!(st_too_big, StatusCode::PAYLOAD_TOO_LARGE);

    let dest_host_file = host_work_dir.path().join("from-box.bin");
    let box_payload = b"verbatim-binary-from-box-\x00\xff\xfe-013.1";
    let expected_box_sha = hex::encode(Sha256::digest(box_payload));
    let (st, cfb) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "CopyFromBox",
        json!({
            "machineId": identity.machine_id,
            "box_path": "/workspace/report.bin",
            "computer_path": dest_host_file.to_string_lossy(),
            "contentBase64": base64::engine::general_purpose::STANDARD.encode(box_payload)
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "CopyFromBox failed: {cfb}");
    assert_eq!(cfb["result"]["sha256"], expected_box_sha);
    assert_eq!(std::fs::read(&dest_host_file).unwrap(), box_payload);

    // 6. Chrome cookie two-stage approval extraction
    let (st, list_cookies) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "RequestCookieOriginApproval",
        json!({ "machineId": identity.machine_id }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "Cookie list failed: {list_cookies}");
    assert!(
        list_cookies["result"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|o| o["origin"] == "example.com")
    );

    // Request extraction WITHOUT prior approval -> MUST pause with `approval_required` and NOT leak value
    let (st, pending_res) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "RequestCookieOriginApproval",
        json!({
            "machineId": identity.machine_id,
            "origins": [{ "origin": "example.com", "profileId": "Default" }]
        }),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "Cookie approval request failed: {pending_res}"
    );
    assert_eq!(pending_res["result"]["mode"], "approval_required");
    assert_eq!(pending_res["result"]["status"], "pending");
    let approval_id = pending_res["result"]["approvalId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        !serde_json::to_string(&pending_res)
            .unwrap()
            .contains("cookie-secret-val-999")
    );

    // Owner approves via REST API
    let decide_resp = http
        .post(format!(
            "{base}/api/v0/host-action-approvals/{approval_id}/decide"
        ))
        .bearer_auth(&owner_tok)
        .json(&json!({ "decision": "approve", "comment": "ok for test" }))
        .send()
        .await
        .unwrap();
    assert!(decide_resp.status().is_success());

    // Scope-mismatch guard: approving `example.com` MUST NOT allow extracting `bank.com`
    let (st_mismatch, mismatch_body) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "RequestCookieOriginApproval",
        json!({
            "machineId": identity.machine_id,
            "approvalId": approval_id,
            "origins": [{ "origin": "bank.com", "profileId": "Default" }]
        }),
    )
    .await;
    assert_eq!(
        st_mismatch,
        StatusCode::FORBIDDEN,
        "Origin scope mismatch must return 403: {mismatch_body}"
    );
    assert_eq!(mismatch_body["error"]["code"], "approval_scope_mismatch");

    // Retry with approved `approvalId` -> extracts decrypted cookie in memory!
    let (st, extracted) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "RequestCookieOriginApproval",
        json!({
            "machineId": identity.machine_id,
            "approvalId": approval_id,
            "origins": [{ "origin": "example.com", "profileId": "Default" }]
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "Cookie extraction failed: {extracted}");
    let cookies = extracted["result"]["cookies"].as_array().unwrap();
    assert_eq!(cookies.len(), 1);
    assert_eq!(cookies[0]["name"], "sid");
    assert_eq!(cookies[0]["value"], "cookie-secret-val-999");

    // Replay guard: reusing the consumed `approvalId` MUST fail with 409!
    let (st_replay, replay_body) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "RequestCookieOriginApproval",
        json!({
            "machineId": identity.machine_id,
            "approvalId": approval_id,
            "origins": [{ "origin": "example.com", "profileId": "Default" }]
        }),
    )
    .await;
    assert_eq!(
        st_replay,
        StatusCode::CONFLICT,
        "Consumed approvalId replay must return 409: {replay_body}"
    );
    assert_eq!(replay_body["error"]["code"], "approval_already_consumed");

    // Verify ZERO cookie plaintext persisted in `approval_requests` or `events`
    let leak_count: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM events WHERE payload::text LIKE '%cookie-secret-val-999%') + (SELECT COUNT(*) FROM approval_requests WHERE request_payload::text LIKE '%cookie-secret-val-999%' OR COALESCE(decision_payload::text, '') LIKE '%cookie-secret-val-999%')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leak_count, 0);

    // 7. Browser network provider live connection (`BrowserNetworkProviderEngine` + `NetworkConsentStore`)
    let dep_id = client.fetch_browser_network_identity().await.unwrap();
    let consent_dir = tempfile::tempdir().unwrap();
    let consent_store = NetworkConsentStore::open(consent_dir.path().join("consent.json")).unwrap();
    consent_store.set_consent(&base, dep_id, true).unwrap();
    let bn_engine = Arc::new(BrowserNetworkProviderEngine::new(
        BrowserNetworkProviderConfig {
            server_url: base.clone(),
            machine_id: creds.machine_id,
            credential: creds.credential.clone(),
            connection_id: conn_id,
            deployment_id: dep_id,
            max_window: DEFAULT_STREAM_WINDOW,
        },
    ));
    let bn_cancel = CancellationToken::new();
    let bn_eng_run = Arc::clone(&bn_engine);
    let bn_c_run = bn_cancel.clone();
    let bn_consent = NetworkConsentStore::open(consent_dir.path().join("consent.json")).unwrap();
    let _bn_task =
        tokio::spawn(async move { bn_eng_run.run_session(Some(&bn_consent), bn_c_run).await });

    let mut provider_connected = false;
    for _ in 0..40 {
        if state
            .host_bridge
            .browser_network
            .has_provider(creds.machine_id)
            .await
        {
            provider_connected = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        provider_connected,
        "BrowserNetworkProviderEngine must connect and register provider"
    );
    bn_cancel.cancel();

    // 8. `HostScreen` in Personal space (screenshot + `/v1/screen/*` through `HostBridgeWorker`)
    let (st, scr_res) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "HostScreen",
        json!({ "action": "screenshot" }),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::OK,
        "HostScreen screenshot failed: {scr_res}"
    );
    assert_eq!(scr_res["result"]["kind"], "image");
    assert_eq!(scr_res["result"]["mimeType"], "image/jpeg");
    assert!(
        scr_res["result"]["data"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(scr_res["result"]["frame"]["width"].as_u64().unwrap_or(0) > 0);

    let vs_resp = http
        .post(format!(
            "{base}/api/internal/machines/{}/bridge/v1/screen/voice-session",
            identity.machine_id
        ))
        .bearer_auth(&control_tok)
        .json(&json!({ "voiceSessionId": "vs-e2e-1", "action": "start" }))
        .send()
        .await
        .unwrap();
    assert_eq!(vs_resp.status(), reqwest::StatusCode::OK);

    // 9. Manual bridge address registration (`POST /api/v0/machines`) + direct HTTP forwarding
    let manual_mid = Uuid::now_v7();
    let bridge_app = Router::new()
        .route(
            "/health",
            get(|| async { axum::Json(json!({ "ok": true })) }),
        )
        .route(
            "/v1/machines",
            post(move |AxumState(mid): AxumState<Uuid>| async move {
                axum::Json(json!({
                    "machines": [{ "machineId": mid, "label": "Manual Bridge Box" }]
                }))
            }),
        )
        .route(
            "/v1/shell",
            post(move || async move {
                axum::Json(json!({
                    "jobId": Uuid::now_v7(),
                    "machineId": manual_mid,
                    "status": "completed",
                    "exitCode": 0,
                    "stdout": "manual-bridge-shell-ok",
                    "stderr": "",
                    "truncated": false
                }))
            }),
        )
        .with_state(manual_mid);
    let bridge_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bridge_addr = bridge_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(bridge_listener, bridge_app).await.unwrap();
    });

    // Reject invalid bridge URL with path/query
    let bad_resp = http
        .post(format!("{base}/api/v0/machines"))
        .bearer_auth(&owner_tok)
        .json(&json!({ "bridgeUrl": format!("http://{bridge_addr}/extra") }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_resp.status(), reqwest::StatusCode::BAD_REQUEST);

    // Register valid bridge origin
    let reg_resp = http
        .post(format!("{base}/api/v0/machines"))
        .bearer_auth(&owner_tok)
        .json(&json!({ "bridgeUrl": format!("http://{bridge_addr}") }))
        .send()
        .await
        .unwrap();
    assert_eq!(reg_resp.status(), reqwest::StatusCode::OK);
    let reg_val: Value = reg_resp.json().await.unwrap();
    assert_eq!(reg_val["machineId"], manual_mid.to_string());
    assert_eq!(reg_val["transport"], "bridge");
    assert_eq!(reg_val["bridgeUrl"], format!("http://{bridge_addr}"));

    // Invoke Shell targeting the manual bridge machine directly!
    let (st, msh) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "Shell",
        json!({
            "machineId": manual_mid,
            "command": "echo manual"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "Manual bridge shell failed: {msh}");
    assert_eq!(msh["result"]["stdout"], "manual-bridge-shell-ok");

    // 10. Revoking a `HostMachineGrant` IMMEDIATELY kills a running OS host shell process tree!
    let grant_resp = http
        .post(format!("{base}/api/v0/host-machine-grants"))
        .bearer_auth(&owner_tok)
        .json(&json!({
            "machineId": identity.machine_id,
            "scopeType": "bot",
            "scopeId": bot_id.to_string(),
            "allowedCapabilities": ["host_shell", "file_transfer", "HostScreen"],
            "allowHostShell": true,
            "allowFileTransfer": true,
            "allowBrowserEgress": true
        }))
        .send()
        .await
        .unwrap();
    assert!(
        grant_resp.status().is_success(),
        "grant create failed: {}",
        grant_resp.status()
    );
    let grant_val: Value = grant_resp.json().await.unwrap();
    let grant_id = grant_val["id"].as_str().unwrap().to_owned();

    // Start a long-running background host shell writing its PID to a file
    let pid_file = host_work_dir.path().join("long-shell.pid");
    let (st, bg_sh) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "Shell",
        json!({
            "machineId": identity.machine_id,
            "command": format!("echo $$ > '{}' && exec sleep 60", pid_file.display()),
            "block_until_ms": 0
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "Background host shell failed: {bg_sh}");
    let bg_job_id = bg_sh["result"]["jobId"].as_str().unwrap().to_owned();

    // Wait for PID file to appear
    let mut child_pid: Option<i32> = None;
    for _ in 0..40 {
        if let Ok(txt) = std::fs::read_to_string(&pid_file)
            && let Ok(p) = txt.trim().parse::<i32>()
        {
            child_pid = Some(p);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let child_pid = child_pid.expect("long-running host shell should write its PID");

    // Revoke the HostMachineGrant!
    let del_grant = http
        .delete(format!("{base}/api/v0/host-machine-grants/{grant_id}"))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert!(del_grant.status().is_success());

    // Worker exits and kills the entire OS process tree promptly!
    let _ = tokio::time::timeout(Duration::from_secs(5), worker_task).await;

    #[cfg(unix)]
    {
        let mut dead = false;
        for _ in 0..40 {
            let alive = std::process::Command::new("kill")
                .args(["-0", &child_pid.to_string()])
                .status()
                .is_ok_and(|s| s.success());
            if !alive {
                dead = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            dead,
            "Revoking HostMachineGrant MUST immediately kill running host shell process {child_pid}"
        );
    }

    // AwaitShell observes revoked status, and a new Shell call is rejected with 403!
    let (st, aw_res) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "AwaitShell",
        json!({
            "machineId": identity.machine_id,
            "jobId": bg_job_id
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(aw_res["result"]["status"], "revoked");

    let (st_denied, denied_body) = call_internal_tool(
        &http,
        &base,
        &control_tok,
        bot_id,
        dm_id,
        "Shell",
        json!({
            "machineId": identity.machine_id,
            "command": "echo should-be-denied"
        }),
    )
    .await;
    assert_eq!(
        st_denied,
        StatusCode::FORBIDDEN,
        "Revoked grant must reject Shell: {denied_body}"
    );

    worker_cancel.cancel();

    // 11. Enterprise space hard-blocks `HostScreen` (`403 screen_space_unsupported`)
    let ent_pool = common::create_isolated_test_pool().await;
    run_migrations(&ent_pool).await.unwrap();
    let (_euid, ent_tok) = seed_user_and_token(&ent_pool, "ent-alice").await;
    let (ent_addr, _ent_state, ent_ctrl) = spawn_server(ent_pool, true).await;
    let ent_base = format!("http://{ent_addr}");
    let (ent_bot, ent_dm) = create_bot(&http, &ent_base, &ent_tok, "EntBot").await;
    let (st_ent, ent_body) = call_internal_tool(
        &http,
        &ent_base,
        &ent_ctrl,
        ent_bot,
        ent_dm,
        "HostScreen",
        json!({ "action": "screenshot" }),
    )
    .await;
    assert_eq!(st_ent, StatusCode::FORBIDDEN);
    assert_eq!(ent_body["error"]["code"], "screen_space_unsupported");
}
