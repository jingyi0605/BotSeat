//! Ephemeral PG17 end-to-end tests for `Spec 010.8` (Personal Slack Connector):
//! 1. One-click Chrome discovery (`GET .../slack-chrome/discover`) via real `HostBridgeWorker`
//!    + `ChromeCookieCollector` (Stage 1 enumeration, zero cookie values)
//! 2. Strict owner approval gate (`approval_requests(kind = 'host_action')`): unapproved connect
//!    returns `approval_required`, single-use consumption after approval, replay blocked
//! 3. Full real Chrome encrypted SQLite cookie decryption -> in-memory `xoxd` -> `xoxc`
//!    multi-workspace selection -> `auth.test` -> encrypted `secrets_enc` storage -> `ready`
//! 4. Manual token paste fallback (bad token rejected without echo; valid token connects)
//! 5. Expired-session detection (`invalid_auth`) -> `401 slack_session_expired` + DB status
//!    converges to `needs_auth` (`config.sessionHealth = "expired"`) + `event_log` notification
//! 6. Zero plaintext secret (`xoxc-`/`xoxd-`) in HTTP responses, `config`, `approval_requests`,
//!    `event_log`, or `supervisor.json`.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::extract::{Query, State as AxumState};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_core::enums::{HostDeviceKind, PasswordAlgo, PluginConnectionStatus};
use botseat_core::host_bridge::{HostPlatform, WEBKIT_TO_UNIX_EPOCH_SECS};
use botseat_core::models::User;
use botseat_core::new_uuid_v7;
use botseat_core::plugin_triggers::SLACK_STEALTH_PLUGIN_KEY;
use botseat_db::{IdentityRepo, Spec010PluginRepo, run_migrations};
use botseat_host_bridge::chrome_cookies::decrypt::encrypt_test_chrome_cbc_cookie;
use botseat_host_bridge::chrome_cookies::{
    ChromeCookieCollector, StaticCookieKeyProvider, TestCookieRow, create_test_chrome_cookies_db,
};
use botseat_host_bridge::enrollment::EnrollRequestPayload;
use botseat_host_bridge::{
    HostBridgeDispatcher, HostBridgeWorker, IdentityResolveOptions, MachineEnrollmentClient,
    SystemHardwareIdProvider, resolve_or_persist_machine_identity,
};
use botseat_server::auth::session::issue_local_session;
use botseat_server::{AppState, EventWakeupHub, ServerConfig, build_app};
use chrono::Utc;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone)]
struct MockSlackServerState {
    expired: Arc<AtomicBool>,
}

async fn mock_slack_client_bootstrap(
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let cookie = headers
        .get("cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !cookie.contains("d=xoxd-chrome-cookie-secret-999") {
        return (StatusCode::UNAUTHORIZED, "unauthorized".to_owned());
    }
    if q.get("domain").map(String::as_str) == Some("beta.slack.com") {
        return (
            StatusCode::OK,
            r#"<html><script>var boot_data={"api_token":"xoxc-beta-secret-token-88888","team_id":"T22222222","team_name":"Beta Corp","team_domain":"beta"};</script></html>"#.to_owned(),
        );
    }
    (
        StatusCode::OK,
        json!({
            "teams": {
                "T11111111": { "name": "Alpha Corp", "domain": "alpha", "token": "xoxc-alpha-secret-token-77777" },
                "T22222222": { "name": "Beta Corp", "domain": "beta", "token": "xoxc-beta-secret-token-88888" }
            }
        })
        .to_string(),
    )
}

async fn mock_slack_auth_test(
    AxumState(st): AxumState<MockSlackServerState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if st.expired.load(Ordering::SeqCst) {
        return (
            StatusCode::OK,
            Json(json!({ "ok": false, "error": "invalid_auth" })),
        );
    }
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let cookie = headers
        .get("cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let ok_chrome = auth == "Bearer xoxc-beta-secret-token-88888"
        && cookie.contains("d=xoxd-chrome-cookie-secret-999");
    let ok_manual = auth == "Bearer xoxc-manual-secret-token-55555"
        && cookie.contains("d=xoxd-manual-cookie-secret-666");
    if !ok_chrome && !ok_manual {
        return (
            StatusCode::OK,
            Json(json!({ "ok": false, "error": "invalid_auth" })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "team_id": "T22222222",
            "team": "Beta Corp",
            "user_id": "U000OWNER1",
            "user": "jackson",
            "url": "https://beta.slack.com/"
        })),
    )
}

async fn mock_slack_conversations_list(
    AxumState(st): AxumState<MockSlackServerState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if st.expired.load(Ordering::SeqCst) {
        return (
            StatusCode::OK,
            Json(json!({ "ok": false, "error": "invalid_auth" })),
        );
    }
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !auth.starts_with("Bearer xoxc-") {
        return (
            StatusCode::OK,
            Json(json!({ "ok": false, "error": "invalid_auth" })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "channels": [
                { "id": "C0123456789", "name": "general", "is_channel": true, "is_member": true }
            ]
        })),
    )
}

async fn spawn_mock_slack() -> (String, MockSlackServerState, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let st = MockSlackServerState {
        expired: Arc::new(AtomicBool::new(false)),
    };
    let app = Router::new()
        .route("/client", get(mock_slack_client_bootstrap))
        .route("/api/auth.test", post(mock_slack_auth_test))
        .route(
            "/api/conversations.list",
            get(mock_slack_conversations_list),
        )
        .with_state(st.clone());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), st, handle)
}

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

async fn spawn_server(pool: sqlx::PgPool) -> (SocketAddr, AppState) {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = ServerConfig::for_tests(tmp.keep());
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
    (addr, state)
}

#[tokio::test]
async fn spec010_8_slack_chrome_approval_manual_fallback_expiry_and_zero_leak_pg() {
    let pool = common::create_isolated_test_pool().await;
    run_migrations(&pool).await.unwrap();

    let (slack_base, slack_state, slack_handle) = spawn_mock_slack().await;
    let (addr, state) = spawn_server(pool.clone()).await;
    let server_url = format!("http://{addr}");
    let (owner_id, token) = seed_user_and_token(&pool, "slack_e2e_owner").await;

    // 1. Seed a real encrypted Chrome Cookies DB containing `.slack.com` `d` cookie and start a real HostBridgeWorker
    let chrome_td = tempfile::tempdir().unwrap();
    let chrome_root = chrome_td.path().join("Chrome");
    std::fs::create_dir_all(&chrome_root).unwrap();
    std::fs::write(
        chrome_root.join("Local State"),
        serde_json::to_vec(&json!({
            "profile": { "info_cache": { "Default": { "name": "Personal" } } }
        }))
        .unwrap(),
    )
    .unwrap();
    let master_pw = b"test-chrome-keychain-pw";
    let future_webkit_us =
        (Utc::now().timestamp() + 86_400 + WEBKIT_TO_UNIX_EPOCH_SECS) * 1_000_000;
    let enc_d = encrypt_test_chrome_cbc_cookie(
        master_pw,
        HostPlatform::Macos,
        ".slack.com",
        "xoxd-chrome-cookie-secret-999",
        24,
    );
    create_test_chrome_cookies_db(
        &chrome_root.join("Default/Network/Cookies"),
        24,
        &[TestCookieRow {
            host_key: ".slack.com".to_owned(),
            name: "d".to_owned(),
            plain_value: String::new(),
            encrypted_value: enc_d,
            path: "/".to_owned(),
            expires_utc: future_webkit_us,
            is_secure: true,
            is_httponly: true,
            has_expires: true,
            samesite: 0,
            partition_key: String::new(),
        }],
    )
    .unwrap();

    let collector = Arc::new(ChromeCookieCollector::new(
        chrome_root,
        Arc::new(StaticCookieKeyProvider::from_passphrase(
            HostPlatform::Macos,
            master_pw,
        )),
    ));

    let id_td = tempfile::tempdir().unwrap();
    let resolved_id = resolve_or_persist_machine_identity(
        &IdentityResolveOptions {
            app_data_path: Some(id_td.path().to_path_buf()),
            user_data_path: id_td.path().to_path_buf(),
            explicit_user_data_dir_flag: false,
        },
        &SystemHardwareIdProvider,
    )
    .unwrap();
    let enroll_client = MachineEnrollmentClient::new(&server_url).unwrap();
    let enrolled = enroll_client
        .enroll(
            &token,
            &EnrollRequestPayload {
                machine_id: resolved_id.machine_id,
                hardware_fingerprint: resolved_id.hardware_fingerprint.clone(),
                label: "Test MacBook".to_owned(),
                device_kind: HostDeviceKind::Desktop,
            },
        )
        .await
        .unwrap();
    let _conn_relay = enroll_client.connect().await.unwrap();

    let mut dispatcher = HostBridgeDispatcher::new();
    dispatcher.register_capability("RequestCookieOriginApproval", collector);
    let worker_cancel = CancellationToken::new();
    let worker = Arc::new(HostBridgeWorker::new(
        enroll_client.clone(),
        enrolled.machine_id,
        "Test MacBook",
        Arc::new(dispatcher),
    ));
    worker.report_heartbeat().await.unwrap();
    let wc = worker_cancel.clone();
    let w_run = Arc::clone(&worker);
    let worker_handle = tokio::spawn(async move {
        let _ = w_run.run(wc).await;
    });

    // Wait until host bridge worker registers online
    for _ in 0..40 {
        if state
            .host_bridge
            .relay
            .online_machine_ids()
            .await
            .contains(&enrolled.machine_id)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 2. Create a `slack-stealth` connection pointed at our local mock Slack server
    let http = reqwest::Client::new();
    let plugin_repo = Spec010PluginRepo::new(pool.clone());
    let conn_id = new_uuid_v7();
    let now = Utc::now();
    plugin_repo
        .insert_connection(&botseat_core::models::PluginConnection {
            id: conn_id,
            plugin_key: SLACK_STEALTH_PLUGIN_KEY.to_owned(),
            account_label: "My Slack".to_owned(),
            status: PluginConnectionStatus::Disconnected,
            config: json!({
                "ownerUserId": owner_id,
                "persistentState": true,
                "slackApiBaseUrl": format!("{slack_base}/api"),
                "slackWebBaseUrl": slack_base,
                "slackWatchPollMs": 200,
                "runtime_generation": 1,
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

    // 3. Stage 1 Discover: enumerates Chrome Slack profiles without leaking cookies
    let disc_resp = http
        .get(format!(
            "{server_url}/api/v0/plugin-connections/{conn_id}/slack-chrome/discover"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(disc_resp.status(), 200);
    let disc_text = disc_resp.text().await.unwrap();
    assert!(!disc_text.contains("xoxd-"));
    let disc: Value = serde_json::from_str(&disc_text).unwrap();
    assert_eq!(disc["available"], true);
    assert_eq!(disc["slackProfiles"].as_array().unwrap().len(), 1);

    // 4. Stage 2 Connect without approval -> MUST return approval_required (zero cookie leak)
    let req_resp = http
        .post(format!(
            "{server_url}/api/v0/plugin-connections/{conn_id}/slack-chrome/connect"
        ))
        .bearer_auth(&token)
        .json(&json!({ "profileDir": "Default" }))
        .send()
        .await
        .unwrap();
    assert_eq!(req_resp.status(), 200);
    let req_json: Value = req_resp.json().await.unwrap();
    assert_eq!(req_json["status"], "approval_required");
    let approval_id = Uuid::parse_str(req_json["approvalId"].as_str().unwrap()).unwrap();

    // 5. Approve via real `/api/v0/host-action-approvals/{id}/decide` -> retry connect -> select_workspace
    let decide_resp = http
        .post(format!(
            "{server_url}/api/v0/host-action-approvals/{approval_id}/decide"
        ))
        .bearer_auth(&token)
        .json(&json!({ "decision": "approve" }))
        .send()
        .await
        .unwrap();
    assert_eq!(decide_resp.status(), 200);

    let sel_resp = http
        .post(format!(
            "{server_url}/api/v0/plugin-connections/{conn_id}/slack-chrome/connect"
        ))
        .bearer_auth(&token)
        .json(&json!({ "profileDir": "Default", "approvalId": approval_id }))
        .send()
        .await
        .unwrap();
    assert_eq!(sel_resp.status(), 200);
    let sel_text = sel_resp.text().await.unwrap();
    assert!(!sel_text.contains("xoxc-"));
    assert!(!sel_text.contains("xoxd-"));
    let sel_json: Value = serde_json::from_str(&sel_text).unwrap();
    assert_eq!(sel_json["status"], "select_workspace");
    assert_eq!(sel_json["workspaces"].as_array().unwrap().len(), 2);
    let selection_token = sel_json["selectionToken"].as_str().unwrap().to_owned();

    // 6. Replaying the consumed approvalId MUST fail!
    let replay_resp = http
        .post(format!(
            "{server_url}/api/v0/plugin-connections/{conn_id}/slack-chrome/connect"
        ))
        .bearer_auth(&token)
        .json(&json!({ "profileDir": "Default", "approvalId": approval_id }))
        .send()
        .await
        .unwrap();
    assert_eq!(replay_resp.status(), 409);

    // 7. Pick Beta workspace -> auth.test succeeds -> encrypted secrets stored -> status ready (ZERO secret leak)
    let ready_resp = http
        .post(format!(
            "{server_url}/api/v0/plugin-connections/{conn_id}/slack-chrome/connect"
        ))
        .bearer_auth(&token)
        .json(&json!({
            "selectionToken": selection_token,
            "workspaceDomain": "beta.slack.com"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ready_resp.status(), 200);
    let ready_text = ready_resp.text().await.unwrap();
    assert!(!ready_text.contains("xoxc-"));
    assert!(!ready_text.contains("xoxd-"));
    let ready_json: Value = serde_json::from_str(&ready_text).unwrap();
    assert_eq!(ready_json["status"], "ready");
    assert_eq!(ready_json["workspace"]["teamId"], "T22222222");

    let db_conn = plugin_repo.get_connection(conn_id).await.unwrap().unwrap();
    assert_eq!(db_conn.status, PluginConnectionStatus::Ready);
    assert!(db_conn.secrets_enc.is_some());
    assert_eq!(db_conn.config["authMethod"], "chrome_bridge");
    assert_eq!(db_conn.config["sessionHealth"], "valid");
    let db_cfg_str = db_conn.config.to_string();
    assert!(!db_cfg_str.contains("xoxc-"));
    assert!(!db_cfg_str.contains("xoxd-"));

    // Verify masked configuration endpoint never leaks plaintext secrets
    let cfg_resp = http
        .get(format!(
            "{server_url}/api/v0/plugin-connections/{conn_id}/configuration"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    let cfg_text = cfg_resp.text().await.unwrap();
    assert!(!cfg_text.contains("xoxc-"));
    assert!(!cfg_text.contains("xoxd-"));
    assert!(cfg_text.contains("\"configured\":true"));

    // 8. Simulate expired session -> test endpoint returns 401 AND flips DB status to needs_auth
    slack_state.expired.store(true, Ordering::SeqCst);
    let test_exp = http
        .post(format!(
            "{server_url}/api/v0/plugin-connections/{conn_id}/test"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(test_exp.status(), 401);
    let db_expired = plugin_repo.get_connection(conn_id).await.unwrap().unwrap();
    assert_eq!(db_expired.status, PluginConnectionStatus::NeedsAuth);
    assert_eq!(db_expired.config["sessionHealth"], "expired");

    // 9. Manual token paste fallback: reject bad token without echo, accept valid token & reconnect
    let bad_save = http
        .put(format!(
            "{server_url}/api/v0/plugin-connections/{conn_id}/configuration"
        ))
        .bearer_auth(&token)
        .json(&json!({
            "values": {},
            "secrets": {
                "SLACK_BROWSER_TOKEN": { "mode": "replace", "value": "bad-token-do-not-echo" }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_save.status(), 400);
    let bad_text = bad_save.text().await.unwrap();
    assert!(!bad_text.contains("do-not-echo"));

    slack_state.expired.store(false, Ordering::SeqCst);
    let good_save = http
        .put(format!(
            "{server_url}/api/v0/plugin-connections/{conn_id}/configuration"
        ))
        .bearer_auth(&token)
        .json(&json!({
            "values": { "SLACK_READ_ONLY": false },
            "secrets": {
                "SLACK_BROWSER_TOKEN": { "mode": "replace", "value": "xoxc-manual-secret-token-55555" },
                "SLACK_SESSION_COOKIE": { "mode": "replace", "value": "xoxd-manual-cookie-secret-666" }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(good_save.status(), 200);
    let good_save_text = good_save.text().await.unwrap();
    assert!(!good_save_text.contains("xoxc-"));
    assert!(!good_save_text.contains("xoxd-"));

    let manual_conn_resp = http
        .post(format!(
            "{server_url}/api/v0/plugin-connections/{conn_id}/connect"
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(manual_conn_resp.status(), 200);
    let db_reconnected = plugin_repo.get_connection(conn_id).await.unwrap().unwrap();
    assert_eq!(db_reconnected.status, PluginConnectionStatus::Ready);
    assert_eq!(db_reconnected.config["sessionHealth"], "valid");

    // 10. Invoke a real Slack tool (`channels_list`) via the real `botseat-connector slack-stealth`
    //     supervised binary and verify `supervisor.json` on disk has ZERO secret leakage!
    let invoke_resp = http
        .post(format!(
            "{server_url}/api/v0/plugin-connections/{conn_id}/invoke"
        ))
        .bearer_auth(&token)
        .json(&json!({
            "callId": format!("call-{}", new_uuid_v7().simple()),
            "toolName": "channels_list",
            "arguments": {}
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(invoke_resp.status(), 200);
    let invoke_text = invoke_resp.text().await.unwrap();
    assert!(invoke_text.contains("C0123456789"));
    assert!(!invoke_text.contains("xoxc-"));
    assert!(!invoke_text.contains("xoxd-"));

    let (_, acct_state_dir) = state
        .connector_supervisor
        .account_state_dir(SLACK_STEALTH_PLUGIN_KEY, &conn_id.to_string())
        .unwrap();
    let sup_json = std::fs::read_to_string(acct_state_dir.join("supervisor.json")).unwrap();
    assert!(!sup_json.contains("xoxc-"));
    assert!(!sup_json.contains("xoxd-"));

    // Verify ZERO xoxc/xoxd strings exist anywhere in approval_requests or events
    let leak_count: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM approval_requests WHERE request_payload::text LIKE '%xoxc-%' OR request_payload::text LIKE '%xoxd-%') + (SELECT count(*) FROM events WHERE payload::text LIKE '%xoxc-%' OR payload::text LIKE '%xoxd-%')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leak_count, 0);

    state.connector_supervisor.stop_all().await;
    worker_cancel.cancel();
    let _ = worker_handle.await;
    slack_handle.abort();
}
