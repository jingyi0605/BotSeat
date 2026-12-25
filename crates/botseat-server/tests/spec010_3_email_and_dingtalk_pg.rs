//! Spec 010.3 PG17 integration tests (`botseat-server`):
//! 1. Native IMAP/SMTP mailbox connect/test probe (auth failure redacts password; valid login -> Ready)
//! 2. Bot built-in `DraftExternalMessage` tool (pre-create verify, pending card, owner Send -> second verify -> native SMTP + IMAP Sent append, replay blocked)
//! 3. `GET/POST /api/v0/plugins/dingtalk-workspace/runtime` & `POST /api/internal/dingtalk/exec` running directly on the `botseat-server` host with ZERO `computer` container (409 when uninstalled, 400 on invalid action, 200 status/install/exec).

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use botseat_core::enums::{BotStatus, EnterpriseLifecycle, PasswordAlgo, SpaceType};
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, User};
use botseat_db::{BotRepo, IdentityRepo, Spec010PluginRepo};
use botseat_server::AppState;
use chrono::Utc;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tower::ServiceExt;

use common::TestApp;

async fn send_json(
    state: &AppState,
    method: Method,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json");
    let req_body = match body {
        Some(v) => Body::from(serde_json::to_vec(&v).unwrap()),
        None => Body::empty(),
    };
    let resp = botseat_server::build_app(state.clone())
        .oneshot(builder.body(req_body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, val)
}

async fn login_owner(state: &AppState) -> (String, String) {
    let id_repo = IdentityRepo::new(state.pool.clone());
    let now = Utc::now();
    let owner_id = new_uuid_v7().to_string();
    let hash = botseat_db::hash_password_argon2id("owner-pass-123").unwrap();
    id_repo
        .upsert_user(&User {
            id: owner_id.clone(),
            username: Some("spec0103owner".to_owned()),
            display_name: Some("Owner".to_owned()),
            email: Some("spec0103owner@example.com".to_owned()),
            account_source: "local".to_owned(),
            password_hash: Some(hash),
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: false,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/v0/auth/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            serde_json::to_vec(&json!({
                "username": "spec0103owner",
                "password": "owner-pass-123"
            }))
            .unwrap(),
        ))
        .unwrap();
    let resp = botseat_server::build_app(state.clone())
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    (owner_id, cookie)
}

#[derive(Debug)]
struct MockImap {
    user: String,
    pass: String,
    folders: BTreeMap<String, Vec<(u32, Vec<u8>)>>,
    next_uid: u32,
}

async fn spawn_imap(st: Arc<Mutex<MockImap>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let st = Arc::clone(&st);
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let _ = w.write_all(b"* OK Ready\r\n").await;
                let mut selected = "INBOX".to_owned();
                let mut line = String::new();
                loop {
                    line.clear();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let t = line.trim_end_matches(['\r', '\n']);
                    let mut p = t.splitn(3, ' ');
                    let tag = p.next().unwrap_or("");
                    let cmd = p.next().unwrap_or("").to_ascii_uppercase();
                    let rest = p.next().unwrap_or("");
                    match cmd.as_str() {
                        "LOGIN" => {
                            let toks: Vec<String> = rest
                                .split_whitespace()
                                .map(|s| s.trim_matches('"').to_owned())
                                .collect();
                            let ok = {
                                let g = st.lock().unwrap();
                                toks.len() >= 2 && toks[0] == g.user && toks[1] == g.pass
                            };
                            let resp = if ok {
                                format!("{tag} OK LOGIN\r\n")
                            } else {
                                format!("{tag} NO [AUTHENTICATIONFAILED] Bad credentials\r\n")
                            };
                            let _ = w.write_all(resp.as_bytes()).await;
                        }
                        "LIST" => {
                            let _ = w
                                .write_all(
                                    format!(
                                        "* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n\
                                         * LIST (\\HasNoChildren \\Sent) \"/\" \"Sent\"\r\n\
                                         {tag} OK LIST\r\n"
                                    )
                                    .as_bytes(),
                                )
                                .await;
                        }
                        "STATUS" => {
                            let _ = w
                                .write_all(
                                    format!(
                                        "* STATUS \"INBOX\" (MESSAGES 1 UIDNEXT 2 UIDVALIDITY 100)\r\n\
                                         {tag} OK STATUS\r\n"
                                    )
                                    .as_bytes(),
                                )
                                .await;
                        }
                        "EXAMINE" | "SELECT" => {
                            selected = rest.trim().trim_matches('"').to_owned();
                            let _ = w
                                .write_all(format!("* 1 EXISTS\r\n{tag} OK EXAMINE\r\n").as_bytes())
                                .await;
                        }
                        "UID" => {
                            let msgs = st
                                .lock()
                                .unwrap()
                                .folders
                                .get(&selected)
                                .cloned()
                                .unwrap_or_default();
                            for (i, (uid, raw)) in msgs.iter().enumerate() {
                                let hdr = format!(
                                    "* {} FETCH (UID {uid} INTERNALDATE \"24-Dec-2026 08:00:00 +0000\" BODY[] {{{}}}\r\n",
                                    i + 1,
                                    raw.len()
                                );
                                let _ = w.write_all(hdr.as_bytes()).await;
                                let _ = w.write_all(raw).await;
                                let _ = w.write_all(b")\r\n").await;
                            }
                            let _ = w.write_all(format!("{tag} OK UID\r\n").as_bytes()).await;
                        }
                        "APPEND" => {
                            let folder = rest
                                .split_whitespace()
                                .next()
                                .unwrap_or("Sent")
                                .trim_matches('"')
                                .to_owned();
                            let len: usize = rest
                                .rsplit('{')
                                .next()
                                .and_then(|s| s.trim_end_matches('}').parse().ok())
                                .unwrap_or(0);
                            let _ = w.write_all(b"+ Ready\r\n").await;
                            let mut buf = vec![0u8; len];
                            if reader.read_exact(&mut buf).await.is_ok() {
                                let mut crlf = String::new();
                                let _ = reader.read_line(&mut crlf).await;
                                {
                                    let mut g = st.lock().unwrap();
                                    let uid = g.next_uid;
                                    g.next_uid += 1;
                                    g.folders.entry(folder).or_default().push((uid, buf));
                                }
                                let _ =
                                    w.write_all(format!("{tag} OK APPEND\r\n").as_bytes()).await;
                            }
                        }
                        "LOGOUT" => {
                            let _ = w
                                .write_all(format!("* BYE\r\n{tag} OK LOGOUT\r\n").as_bytes())
                                .await;
                            break;
                        }
                        _ => {
                            let _ = w.write_all(format!("{tag} OK\r\n").as_bytes()).await;
                        }
                    }
                }
            });
        }
    });
    port
}

async fn spawn_smtp(sent: Arc<Mutex<Vec<String>>>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let sent = Arc::clone(&sent);
            tokio::spawn(async move {
                let (r, mut w) = stream.into_split();
                let mut reader = BufReader::new(r);
                let _ = w.write_all(b"220 mock.smtp ESMTP\r\n").await;
                let mut line = String::new();
                loop {
                    line.clear();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let u = line.trim().to_ascii_uppercase();
                    if u.starts_with("EHLO") || u.starts_with("HELO") {
                        let _ = w
                            .write_all(b"250-mock.smtp\r\n250 AUTH PLAIN LOGIN\r\n")
                            .await;
                    } else if u.starts_with("AUTH") {
                        let _ = w.write_all(b"235 OK\r\n").await;
                    } else if u == "DATA" {
                        let _ = w.write_all(b"354 Go\r\n").await;
                        let mut body = String::new();
                        loop {
                            let mut dl = String::new();
                            let Ok(dn) = reader.read_line(&mut dl).await else {
                                break;
                            };
                            if dn == 0 || dl == ".\r\n" || dl == ".\n" {
                                break;
                            }
                            body.push_str(&dl);
                        }
                        sent.lock().unwrap().push(body);
                        let _ = w.write_all(b"250 Queued\r\n").await;
                    } else if u == "QUIT" {
                        let _ = w.write_all(b"221 Bye\r\n").await;
                        break;
                    } else {
                        let _ = w.write_all(b"250 OK\r\n").await;
                    }
                }
            });
        }
    });
    port
}

#[tokio::test]
async fn spec010_3_native_email_connect_draft_external_message_and_reviewed_smtp_send() {
    let app = TestApp::new_personal().await;
    let (owner_id, cookie) = login_owner(&app.state).await;

    let bot_id = new_uuid_v7();
    let now = Utc::now();
    BotRepo::new(app.state.pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner_id.clone(),
            name: "MailBot".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: true,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "none".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "all".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();

    // Start local mock IMAP & SMTP servers
    let mut folders = BTreeMap::new();
    folders.insert(
        "INBOX".to_owned(),
        vec![(
            1,
            b"From: client@partner.test\r\nTo: bot@acme.test\r\nSubject: Contract\r\nMessage-ID: <orig-1@partner.test>\r\n\r\nPlease confirm.\r\n"
                .to_vec(),
        )],
    );
    folders.insert("Sent".to_owned(), Vec::new());
    let imap_state = Arc::new(Mutex::new(MockImap {
        user: "bot@acme.test".to_owned(),
        pass: "top-secret-pw".to_owned(),
        folders,
        next_uid: 10,
    }));
    let imap_port = spawn_imap(Arc::clone(&imap_state)).await;
    let smtp_sent = Arc::new(Mutex::new(Vec::<String>::new()));
    let smtp_port = spawn_smtp(Arc::clone(&smtp_sent)).await;

    // 1. Install email plugin -> auto creates connection
    let (st_inst, inst_body) = send_json(
        &app.state,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "email" })),
    )
    .await;
    assert_eq!(st_inst, StatusCode::CREATED, "install body: {inst_body}");
    let conns = Spec010PluginRepo::new(app.state.pool.clone())
        .list_connections(Some("email"))
        .await
        .unwrap();
    let conn_id = conns[0].id;

    // 2. Configure with WRONG password -> connect MUST fail and NEVER leak password
    let (st_cfg_bad, _) = send_json(
        &app.state,
        Method::PUT,
        &format!("/api/v0/plugin-connections/{conn_id}/configuration"),
        &cookie,
        Some(json!({
            "values": {
                "EMAIL_ADDRESS": "bot@acme.test",
                "IMAP_SERVER": format!("imap://127.0.0.1:{imap_port}"),
                "SMTP_SERVER": format!("smtp://127.0.0.1:{smtp_port}"),
                "OWNER_ADDRESSES": "owner@acme.test"
            },
            "secrets": { "EMAIL_PASSWORD": { "mode": "replace", "value": "wrong-password-do-not-leak" } }
        })),
    )
    .await;
    assert_eq!(st_cfg_bad, StatusCode::OK);

    let (st_conn_bad, body_bad) = send_json(
        &app.state,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/connect"),
        &cookie,
        None,
    )
    .await;
    assert_ne!(st_conn_bad, StatusCode::OK);
    assert!(!body_bad.to_string().contains("wrong-password-do-not-leak"));

    // 3. Configure with RIGHT password -> connect succeeds and marks Ready
    let (st_cfg_ok, _) = send_json(
        &app.state,
        Method::PUT,
        &format!("/api/v0/plugin-connections/{conn_id}/configuration"),
        &cookie,
        Some(json!({
            "values": {
                "EMAIL_ADDRESS": "bot@acme.test",
                "IMAP_SERVER": format!("imap://127.0.0.1:{imap_port}"),
                "SMTP_SERVER": format!("smtp://127.0.0.1:{smtp_port}"),
                "OWNER_ADDRESSES": "owner@acme.test"
            },
            "secrets": { "EMAIL_PASSWORD": { "mode": "replace", "value": "top-secret-pw" } }
        })),
    )
    .await;
    assert_eq!(st_cfg_ok, StatusCode::OK);

    let (st_conn_ok, body_ok) = send_json(
        &app.state,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/connect"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_conn_ok, StatusCode::OK, "connect failed: {body_ok}");

    // 4. Bot invokes built-in `DraftExternalMessage` via `/api/internal/tools/call`
    let internal_req = Request::builder()
        .method(Method::POST)
        .uri("/api/internal/tools/call")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::AUTHORIZATION,
            format!(
                "Bearer {}",
                app.state.config.control_token.as_deref().unwrap_or("")
            ),
        )
        .body(Body::from(
            serde_json::to_vec(&json!({
                "toolName": "DraftExternalMessage",
                "botId": bot_id,
                "arguments": {
                    "platform": "email",
                    "providerIdentifier": conn_id.to_string(),
                    "from": "bot@acme.test",
                    "to": ["client@partner.test"],
                    "subject": "Re: Contract",
                    "body": "Confirmed and signed.",
                    "replyToMessageId": "INBOX:1"
                }
            }))
            .unwrap(),
        ))
        .unwrap();
    let draft_resp = botseat_server::build_app(app.state.clone())
        .oneshot(internal_req)
        .await
        .unwrap();
    assert_eq!(draft_resp.status(), StatusCode::OK);
    let draft_val: Value =
        serde_json::from_slice(&to_bytes(draft_resp.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(draft_val["cardState"], "pending");
    assert_eq!(smtp_sent.lock().unwrap().len(), 0);
    let msg_id = draft_val["messageId"].as_str().unwrap();

    // 5. Owner clicks Send -> second account verification + native SMTP send + Sent append
    let (st_send, send_val) = send_json(
        &app.state,
        Method::POST,
        &format!("/api/v0/channel-messages/{msg_id}/external-draft"),
        &cookie,
        Some(json!({ "action": "send" })),
    )
    .await;
    assert_eq!(st_send, StatusCode::OK, "send body: {send_val}");
    assert_eq!(send_val["cardState"], "sent");
    assert_eq!(smtp_sent.lock().unwrap().len(), 1);
    assert!(smtp_sent.lock().unwrap()[0].contains("In-Reply-To: <orig-1@partner.test>"));
    assert_eq!(imap_state.lock().unwrap().folders["Sent"].len(), 1);

    // 6. Replay send MUST be rejected (never double-send)
    let (st_replay, _) = send_json(
        &app.state,
        Method::POST,
        &format!("/api/v0/channel-messages/{msg_id}/external-draft"),
        &cookie,
        Some(json!({ "action": "send" })),
    )
    .await;
    assert_eq!(st_replay, StatusCode::CONFLICT);
    assert_eq!(smtp_sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn spec010_3_dingtalk_workspace_runtime_works_without_computer_container_e2e() {
    // 1. Start `botseat-server` with ZERO `computer` container (`computer_base_url = None`)
    let mut app = TestApp::new_personal().await;
    let mut cfg = (*app.state.config).clone();
    cfg.computer_base_url = None;
    cfg.computer_control_token = None;
    app.state.config = Arc::new(cfg);

    let (_owner_id, cookie) = login_owner(&app.state).await;

    // 2. Before installing dingtalk-workspace -> 409 dingtalk_not_enabled
    let (st_uninst, body_uninst) = send_json(
        &app.state,
        Method::GET,
        "/api/v0/plugins/dingtalk-workspace/runtime",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_uninst, StatusCode::CONFLICT, "got: {body_uninst}");
    assert_eq!(body_uninst["error"]["code"], "dingtalk_not_enabled");

    // 3. Install dingtalk-workspace plugin -> syncs 2 skills + exposes 8 usageTips
    let (st_inst, inst_val) = send_json(
        &app.state,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "dingtalk-workspace" })),
    )
    .await;
    assert_eq!(st_inst, StatusCode::CREATED, "install: {inst_val}");
    assert_eq!(inst_val["syncedSkills"], 2);

    let (st_list, list_val) =
        send_json(&app.state, Method::GET, "/api/v0/plugins", &cookie, None).await;
    assert_eq!(st_list, StatusCode::OK);
    let dt_item = list_val["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["key"] == "dingtalk-workspace")
        .expect("dingtalk-workspace must appear in catalog");
    assert_eq!(dt_item["usageTips"].as_array().unwrap().len(), 8);

    // 4. Invalid action -> 400 dingtalk_action_invalid
    let (st_bad, bad_val) = send_json(
        &app.state,
        Method::POST,
        "/api/v0/plugins/dingtalk-workspace/runtime",
        &cookie,
        Some(json!({ "action": "drop_table" })),
    )
    .await;
    assert_eq!(st_bad, StatusCode::BAD_REQUEST);
    assert_eq!(bad_val["error"]["code"], "dingtalk_action_invalid");

    // 5. GET runtime status -> runs directly on server host with ZERO computer container!
    let (st_get, status_val) = send_json(
        &app.state,
        Method::GET,
        "/api/v0/plugins/dingtalk-workspace/runtime?force=1",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_get, StatusCode::OK, "status body: {status_val}");
    assert!(status_val["connection"].is_string());
    assert!(status_val["installed"].is_boolean());

    // 6. Internal `/api/internal/dingtalk/exec` rejects interactive `auth login` cleanly
    let exec_req = Request::builder()
        .method(Method::POST)
        .uri("/api/internal/dingtalk/exec")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::AUTHORIZATION,
            format!(
                "Bearer {}",
                app.state.config.control_token.as_deref().unwrap_or("")
            ),
        )
        .body(Body::from(json!({ "args": ["auth", "login"] }).to_string()))
        .unwrap();
    let exec_resp = botseat_server::build_app(app.state.clone())
        .oneshot(exec_req)
        .await
        .unwrap();
    assert_eq!(exec_resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
#[ignore = "live acceptance test; requires LIVE_EMAIL_ADDRESS and LIVE_EMAIL_PASSWORD"]
async fn spec010_3_live_gmail_e2e_acceptance() {
    use base64::Engine as _;

    let email_address =
        std::env::var("LIVE_EMAIL_ADDRESS").expect("LIVE_EMAIL_ADDRESS must be set");
    let email_password =
        std::env::var("LIVE_EMAIL_PASSWORD").expect("LIVE_EMAIL_PASSWORD must be set");
    let owner_addresses =
        std::env::var("LIVE_OWNER_ADDRESSES").unwrap_or_else(|_| "none".to_owned());

    let app = TestApp::new_personal().await;
    let (owner_id, cookie) = login_owner(&app.state).await;

    // 0. Install built-in email plugin -> auto creates connection
    let (st_inst, _) = send_json(
        &app.state,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "email" })),
    )
    .await;
    assert_eq!(st_inst, StatusCode::CREATED);
    let conns = Spec010PluginRepo::new(app.state.pool.clone())
        .list_connections(Some("email"))
        .await
        .unwrap();
    let conn_id = conns[0].id.to_string();

    // 1. Negative test: wrong password must fail live IMAP probe AND redact secret from HTTP & DB
    let fake_pw = "intentionally-wrong-live-pw-9999";
    let (st_bad_cfg, _) = send_json(
        &app.state,
        Method::PUT,
        &format!("/api/v0/plugin-connections/{conn_id}/configuration"),
        &cookie,
        Some(json!({
            "values": {
                "EMAIL_ADDRESS": email_address,
                "EMAIL_USERNAME": "auto",
                "IMAP_SERVER": "auto",
                "SMTP_SERVER": "auto",
                "OWNER_ADDRESSES": owner_addresses
            },
            "secrets": {
                "EMAIL_PASSWORD": { "mode": "replace", "value": fake_pw }
            }
        })),
    )
    .await;
    assert_eq!(st_bad_cfg, StatusCode::OK);
    let (st_bad_conn, bad_conn_body) = send_json(
        &app.state,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/connect"),
        &cookie,
        None,
    )
    .await;
    assert!(
        st_bad_conn.is_client_error() || st_bad_conn.is_server_error(),
        "wrong password must not succeed: {st_bad_conn} {bad_conn_body}"
    );
    assert!(
        !bad_conn_body.to_string().contains(fake_pw),
        "wrong password leaked in HTTP response!"
    );
    println!(
        "[LIVE-EMAIL] 1/7 Wrong-password live probe rejected cleanly (HTTP {st_bad_conn}, secret redacted)"
    );

    // 2. Real connection with live Gmail app password + auto IMAP/SMTP detection
    let (st_cfg, cfg_val) = send_json(
        &app.state,
        Method::PUT,
        &format!("/api/v0/plugin-connections/{conn_id}/configuration"),
        &cookie,
        Some(json!({
            "values": {
                "EMAIL_ADDRESS": email_address,
                "EMAIL_USERNAME": "auto",
                "IMAP_SERVER": "auto",
                "SMTP_SERVER": "auto",
                "OWNER_ADDRESSES": owner_addresses
            },
            "secrets": {
                "EMAIL_PASSWORD": { "mode": "replace", "value": email_password }
            }
        })),
    )
    .await;
    assert_eq!(st_cfg, StatusCode::OK, "cfg failed: {cfg_val}");

    let (st_conn, conn_val) = send_json(
        &app.state,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/connect"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_conn, StatusCode::OK, "live connect failed: {conn_val}");

    let (st_test, test_val) = send_json(
        &app.state,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/test"),
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_test, StatusCode::OK, "live test failed: {test_val}");
    println!("[LIVE-EMAIL] 2/7 Live Gmail IMAP/TLS connect & test passed");

    // 3. ListEmailInboxes (verifies BOTSEAT_PLUGIN_ACCOUNT_ID injection & provider detection)
    let (st_ls, ls_val) = send_json(
        &app.state,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": format!("live-ls-{}", new_uuid_v7()),
            "toolName": "ListEmailInboxes",
            "arguments": {}
        })),
    )
    .await;
    assert_eq!(st_ls, StatusCode::OK, "ListEmailInboxes failed: {ls_val}");
    let ls_txt = ls_val["result"]["content"].as_str().unwrap_or("");
    assert!(ls_txt.contains(&email_address), "got: {ls_txt}");
    assert!(
        ls_txt.contains(&conn_id),
        "providerIdentifier missing: {ls_txt}"
    );
    println!("[LIVE-EMAIL] 3/7 ListEmailInboxes => {ls_txt}");

    // 4. Real Gmail SearchEmailThreads + ReadEmailThread (read-only on existing real mailbox mail)
    let (st_s, s_val) = send_json(
        &app.state,
        Method::POST,
        &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
        &cookie,
        Some(json!({
            "callId": format!("live-search-real-{}", new_uuid_v7()),
            "toolName": "SearchEmailThreads",
            "arguments": { "query": "Google", "mode": "hybrid", "limit": 5 }
        })),
    )
    .await;
    assert_eq!(st_s, StatusCode::OK, "SearchEmailThreads failed: {s_val}");
    let search_txt = s_val["result"]["content"].as_str().unwrap_or("");
    println!(
        "[LIVE-EMAIL] 4/7 Live Gmail SearchEmailThreads => {}",
        search_txt.lines().take(6).collect::<Vec<_>>().join(" | ")
    );
    if let Some(pos) = search_txt.find("thread_id ") {
        let after = &search_txt[pos + "thread_id ".len()..];
        let tid = after.split_whitespace().next().unwrap_or("").to_owned();
        let (st_rt, rt_val) = send_json(
            &app.state,
            Method::POST,
            &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
            &cookie,
            Some(json!({
                "callId": format!("live-read-real-{}", new_uuid_v7()),
                "toolName": "ReadEmailThread",
                "arguments": { "thread_id": tid, "max_messages": 2, "body_max_chars": 400 }
            })),
        )
        .await;
        assert_eq!(st_rt, StatusCode::OK, "ReadEmailThread failed: {rt_val}");
        let rt_txt = rt_val["result"]["content"].as_str().unwrap_or("");
        assert!(
            rt_txt.contains("Sender: external, not your owner.") || rt_txt.contains("sent "),
            "ReadEmailThread missing sender trust banner: {rt_txt}"
        );
        println!(
            "[LIVE-EMAIL] 5/7 Live Gmail ReadEmailThread ({tid}) succeeded (len={} chars, has_external_banner={})",
            rt_txt.len(),
            rt_txt.contains("Sender: external, not your owner.")
        );
        if let Some(att_pos) = rt_txt.find("attachment_id ") {
            let att_after = &rt_txt[att_pos + "attachment_id ".len()..];
            let att_id = att_after
                .split(':')
                .take(3)
                .collect::<Vec<_>>()
                .join(":")
                .trim_end_matches(|c: char| {
                    !c.is_ascii_alphanumeric() && c != ':' && c != '-' && c != '_'
                })
                .to_owned();
            let (st_ra, ra_val) = send_json(
                &app.state,
                Method::POST,
                &format!("/api/v0/plugin-connections/{conn_id}/invoke"),
                &cookie,
                Some(json!({
                    "callId": format!("live-att-real-{}", new_uuid_v7()),
                    "toolName": "ReadEmailAttachment",
                    "arguments": { "attachment_id": att_id }
                })),
            )
            .await;
            assert_eq!(
                st_ra,
                StatusCode::OK,
                "ReadEmailAttachment failed: {ra_val}"
            );
            println!("[LIVE-EMAIL] 5b/7 Live Gmail ReadEmailAttachment ({att_id}) ok");
        }
    }

    // 6. Live IMAP poll_new_mail baseline cursor check against real Gmail INBOX
    let poll_res = botseat_plugins::connectors::dispatcher::dispatch_builtin_connector_tool(
        "email",
        "poll_new_mail",
        &json!({}),
        &json!({
            "EMAIL_ADDRESS": email_address,
            "EMAIL_USERNAME": "auto",
            "IMAP_SERVER": "auto",
            "SMTP_SERVER": "auto",
            "OWNER_ADDRESSES": owner_addresses
        }),
        &json!({ "EMAIL_PASSWORD": email_password }),
    )
    .await
    .expect("live poll_new_mail baseline failed");
    assert_eq!(poll_res["events"].as_array().unwrap().len(), 0);
    let cursor = poll_res["cursor"].clone();
    assert!(
        cursor["uidValidity"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(cursor["uidNext"].as_u64().is_some_and(|n| n >= 1));
    println!(
        "[LIVE-EMAIL] 6/7 Live Gmail poll_new_mail baseline cursor ok: uidValidity={}, uidNext={}",
        cursor["uidValidity"], cursor["uidNext"]
    );

    // 7. DraftExternalMessage (Tier 3 builtin) -> reviewed card -> attempt real SMTP over TLS send
    let now = Utc::now();
    let bot_id = new_uuid_v7();
    BotRepo::new(app.state.pool.clone())
        .insert_bot(&Bot {
            id: bot_id,
            owner_user_id: owner_id.clone(),
            name: "LiveMailBot".to_owned(),
            title: None,
            description: None,
            instructions: String::new(),
            voice: None,
            icon: None,
            color: None,
            named_by: None,
            is_primary: true,
            status: BotStatus::Active,
            onboarding_status: "completed".to_owned(),
            space_type: SpaceType::Personal,
            enterprise_lifecycle: EnterpriseLifecycle::Active,
            freeze_reason: None,
            ownership_epoch: 1,
            environment_mode: "none".to_owned(),
            target_computer_id: None,
            required_isolation_rank: 0,
            default_working_directory: None,
            inference_config: None,
            drafting_policy: json!({}),
            template_recipe: None,
            notify_level: "all".to_owned(),
            preferences: json!({}),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();
    let nonce = new_uuid_v7().simple().to_string()[..10].to_owned();
    let subject = format!("[BotSeat Spec 010.3 实机验收] {nonce}");
    let csv_payload = format!("check_id,status\n{nonce},pass\n");
    let csv_b64 = base64::engine::general_purpose::STANDARD.encode(csv_payload.as_bytes());

    let draft_req = Request::builder()
        .method(Method::POST)
        .uri("/api/internal/tools/call")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::AUTHORIZATION,
            format!(
                "Bearer {}",
                app.state.config.control_token.as_deref().unwrap_or("")
            ),
        )
        .body(Body::from(
            json!({
                "toolName": "DraftExternalMessage",
                "botId": bot_id,
                "arguments": {
                    "platform": "email",
                    "providerIdentifier": conn_id,
                    "from": email_address,
                    "to": [email_address],
                    "subject": subject,
                    "body": format!("BotSeat Spec 010.3 live native SMTP/IMAP acceptance verification token: {nonce}"),
                    "attachments": [
                        {
                            "filename": "acceptance.csv",
                            "mimeType": "text/csv",
                            "content": csv_b64
                        }
                    ]
                }
            })
            .to_string(),
        ))
        .unwrap();
    let draft_resp = botseat_server::build_app(app.state.clone())
        .oneshot(draft_req)
        .await
        .unwrap();
    assert_eq!(draft_resp.status(), StatusCode::OK);
    let draft_val: Value =
        serde_json::from_slice(&to_bytes(draft_resp.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(draft_val["cardState"], "pending");
    let msg_id = draft_val["messageId"].as_str().unwrap().to_owned();

    let (st_send, send_val) = send_json(
        &app.state,
        Method::POST,
        &format!("/api/v0/channel-messages/{msg_id}/external-draft"),
        &cookie,
        Some(json!({ "action": "send" })),
    )
    .await;
    assert_eq!(st_send, StatusCode::OK, "live SMTP send failed: {send_val}");
    println!("[LIVE-EMAIL] 7/7 Live SMTP send outcome: {send_val}");
    assert_eq!(
        send_val["cardState"], "sent",
        "live SMTP send outcome: {send_val}"
    );
}

#[tokio::test]
#[ignore = "live acceptance test; installs real dws v1.0.68 directly on server host without computer container"]
async fn spec010_3_live_dingtalk_install_and_status_e2e() {
    let mut app = TestApp::new_personal().await;
    let mut cfg = (*app.state.config).clone();
    cfg.computer_base_url = None;
    cfg.computer_control_token = None;
    app.state.config = Arc::new(cfg);

    let (_owner_id, cookie) = login_owner(&app.state).await;
    let (st_inst, _) = send_json(
        &app.state,
        Method::POST,
        "/api/v0/plugins/install",
        &cookie,
        Some(json!({ "pluginKey": "dingtalk-workspace" })),
    )
    .await;
    assert_eq!(st_inst, StatusCode::CREATED);

    // Trigger real DWS install directly on server host (NO computer container!)
    let (st_act, act_val) = send_json(
        &app.state,
        Method::POST,
        "/api/v0/plugins/dingtalk-workspace/runtime",
        &cookie,
        Some(json!({ "action": "install" })),
    )
    .await;
    assert_eq!(st_act, StatusCode::OK, "install trigger failed: {act_val}");

    // Poll until install operation completes
    let mut final_status = act_val;
    for _ in 0..90 {
        let op_status = final_status["operation"]["status"].as_str().unwrap_or("");
        if op_status != "running" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let (st_g, g_val) = send_json(
            &app.state,
            Method::GET,
            "/api/v0/plugins/dingtalk-workspace/runtime",
            &cookie,
            None,
        )
        .await;
        assert_eq!(st_g, StatusCode::OK);
        final_status = g_val;
    }
    println!(
        "[LIVE-DINGTALK-NO-COMPUTER] Runtime status after real host install: {}",
        serde_json::to_string_pretty(&final_status).unwrap()
    );
    assert_eq!(final_status["installed"], true);
    assert_eq!(final_status["version"], "v1.0.68");
    assert_eq!(final_status["operation"]["status"], "succeeded");

    // Verify direct host `/api/internal/dingtalk/exec` works with ZERO `computer` container
    let exec_req = Request::builder()
        .method(Method::POST)
        .uri("/api/internal/dingtalk/exec")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::AUTHORIZATION,
            format!(
                "Bearer {}",
                app.state.config.control_token.as_deref().unwrap_or("")
            ),
        )
        .body(Body::from(
            json!({ "args": ["auth", "status", "--readonly", "--format", "json"] }).to_string(),
        ))
        .unwrap();
    let exec_resp = botseat_server::build_app(app.state.clone())
        .oneshot(exec_req)
        .await
        .unwrap();
    assert_eq!(exec_resp.status(), StatusCode::OK);
    let exec_val: Value =
        serde_json::from_slice(&to_bytes(exec_resp.into_body(), 1024 * 1024).await.unwrap())
            .unwrap();
    assert_eq!(exec_val["ok"], true, "exec_val: {exec_val}");
    println!(
        "[LIVE-DINGTALK-NO-COMPUTER] /api/internal/dingtalk/exec auth status ok: authenticated={}",
        exec_val["data"]["authenticated"]
    );
    if exec_val["data"]["authenticated"] == json!(true) {
        let todo_req = Request::builder()
            .method(Method::POST)
            .uri("/api/internal/dingtalk/exec")
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::AUTHORIZATION,
                format!(
                    "Bearer {}",
                    app.state.config.control_token.as_deref().unwrap_or("")
                ),
            )
            .body(Body::from(
                json!({ "args": ["todo", "task", "list", "--limit", "2", "--format", "json"] })
                    .to_string(),
            ))
            .unwrap();
        let todo_resp = botseat_server::build_app(app.state.clone())
            .oneshot(todo_req)
            .await
            .unwrap();
        assert_eq!(todo_resp.status(), StatusCode::OK);
        let todo_val: Value =
            serde_json::from_slice(&to_bytes(todo_resp.into_body(), 1024 * 1024).await.unwrap())
                .unwrap();
        assert_eq!(todo_val["ok"], true, "todo_val: {todo_val}");
        assert_eq!(todo_val["data"]["success"], true);
        println!(
            "[LIVE-DINGTALK-NO-COMPUTER] /api/internal/dingtalk/exec todo list ok (count={})",
            todo_val["data"]["result"]["todoCards"]
                .as_array()
                .map_or(0, Vec::len)
        );
    }
}
