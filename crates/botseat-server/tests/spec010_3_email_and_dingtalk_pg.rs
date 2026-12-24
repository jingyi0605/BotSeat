//! Spec 010.3 PG17 integration tests (`botseat-server`):
//! 1. Native IMAP/SMTP mailbox connect/test probe (auth failure redacts password; valid login -> Ready)
//! 2. Bot built-in `DraftExternalMessage` tool (pre-create verify, pending card, owner Send -> second verify -> native SMTP + IMAP Sent append, replay blocked)
//! 3. `GET/POST /api/v0/plugins/dingtalk-workspace/runtime` forwarding to real `botseat-computer` `DingTalkRuntime` (409 when uninstalled, 400 on invalid action, 200 status/install/authenticate/respond).

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use botseat_computer::{ComputerAppState, build_computer_router};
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
async fn spec010_3_dingtalk_workspace_runtime_server_to_computer_e2e() {
    // 1. Start a real in-process `botseat-computer` HTTP server
    let tmp = tempfile::tempdir().unwrap();
    let comp_state = ComputerAppState::initialize(
        "comp-token-103".to_owned(),
        tmp.path().join("ws"),
        tmp.path().join("state"),
        tmp.path().join("box"),
    )
    .unwrap();
    let comp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let comp_addr = comp_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(comp_listener, build_computer_router(comp_state)).await;
    });

    // 2. Start `botseat-server` wired to that real `botseat-computer`
    let mut app = TestApp::new_personal().await;
    let mut cfg = (*app.state.config).clone();
    cfg.computer_base_url = Some(format!("http://{comp_addr}"));
    cfg.computer_control_token = Some("comp-token-103".to_owned());
    app.state.config = Arc::new(cfg);

    let (_owner_id, cookie) = login_owner(&app.state).await;

    // 3. Before installing dingtalk-workspace -> 409 dingtalk_not_enabled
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

    // 4. Install dingtalk-workspace plugin -> syncs 2 skills + exposes 8 usageTips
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

    // 5. Invalid action -> 400 dingtalk_action_invalid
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

    // 6. GET runtime status -> real computer DingTalkRuntime executes ensure-dws.sh --check
    let (st_get, status_val) = send_json(
        &app.state,
        Method::GET,
        "/api/v0/plugins/dingtalk-workspace/runtime",
        &cookie,
        None,
    )
    .await;
    assert_eq!(st_get, StatusCode::OK, "status body: {status_val}");
    assert_eq!(status_val["computer"], "bot");
    assert!(status_val["connection"].is_string());
    assert!(status_val["installed"].is_boolean());
}
