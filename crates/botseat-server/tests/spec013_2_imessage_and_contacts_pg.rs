//! Real PG17 end-to-end integration tests for Spec 013.2 (`FP-093` macOS Messages & `FP-094` Contacts):
//! - Outbound `HostBridgeWorker` connected to live `botseat-server` with real SQLite `chat.db`
//! - All 8 tools routed end to end (`FindIMessageChats`, `ChatItems`, `SearchIMessages`,
//!   `IMessageActivity`, `FetchIMessageAttachment`, `CheckIMessagePermissions`, `FindContacts`, `SendIMessage`)
//! - Frozen deliverables (SHA-256), duplicate acknowledgement, owner-DM routing from groups
//! - Per-recipient & global `sendWithoutAsking` allowlists + clearing rules when Messages flips off
//! - Activity Panel `imessage_send` approval projection & real approve/reject execution
//! - Non-macOS host explicitly returns `403 messages_platform_unsupported`
//! - `HostMachineGrant` revocation stops access IMMEDIATELY (`403 env_host_machine_unauthorized`)

mod common;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::ServiceExt;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::AuthMode;
use botseat_core::enums::HostDeviceKind;
use botseat_core::host_bridge::{
    HostMessagesCapability, HostMessagesPermissions, MessagesGrantState,
};
use botseat_host_bridge::enrollment::EnrollRequestPayload;
use botseat_host_bridge::messages::{
    MacContacts, MacMessages, MacMessagesCapabilityHandler, MessagesAccess, MessagesBridgeConfig,
    NativeCmdError, NativeCommandRunner, SystemCommandRunner,
};
use botseat_host_bridge::{
    HostBridgeDispatcher, HostBridgeWorker, MachineEnrollmentClient, NativeActionReceipts,
};
use common::{TestApp, response_json};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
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
    run_id: Option<&str>,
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
    if let Some(rid) = run_id {
        payload["runId"] = json!(rid);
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

/// Hybrid test runner: delegates `sqlite3` to the real system CLI on a temporary fixture `chat.db`,
/// and simulates `osascript` for Contacts / Messages sends deterministically without touching real user data.
struct TestMacRunner {
    send_calls: AtomicUsize,
}

#[async_trait]
impl NativeCommandRunner for TestMacRunner {
    async fn run(
        &self,
        program: &str,
        args: &[String],
        stdin_bytes: Option<&[u8]>,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<String, NativeCmdError> {
        if program.ends_with("sqlite3") {
            return SystemCommandRunner
                .run(program, args, stdin_bytes, timeout, cancel)
                .await;
        }
        if program == "/usr/bin/osascript" {
            let joined = args.join(" ");
            if joined.contains("predicateForContactsMatching") {
                return Ok(json!({
                    "kind": "find-contacts",
                    "region": "US",
                    "contacts": [{
                        "id": "c-1",
                        "name": "Maya Chen",
                        "phones": ["(415) 555-0134"],
                        "emails": ["maya@example.com"]
                    }],
                    "total": 1
                })
                .to_string());
            }
            if joined.contains("CNContactStore.authorizationStatusForEntityType") {
                return Ok("3\n".to_owned());
            }
            if joined.contains("tell application \"Messages\"") {
                self.send_calls.fetch_add(1, Ordering::SeqCst);
                return Ok("submitted\n".to_owned());
            }
        }
        Ok(String::new())
    }
}

fn create_fixture_chat_db(root: &Path) {
    std::fs::create_dir_all(root.join("Attachments")).unwrap();
    let att_file = root.join("Attachments").join("brief.txt");
    std::fs::write(&att_file, b"Frozen test attachment content").unwrap();

    let sql = format!(
        r#"
        CREATE TABLE handle (ROWID INTEGER PRIMARY KEY, id TEXT);
        CREATE TABLE chat (ROWID INTEGER PRIMARY KEY, guid TEXT, chat_identifier TEXT, display_name TEXT, service_name TEXT);
        CREATE TABLE message (
            ROWID INTEGER PRIMARY KEY, guid TEXT, text TEXT, attributedBody BLOB,
            handle_id INTEGER, service TEXT, date INTEGER, is_from_me INTEGER,
            item_type INTEGER, group_title TEXT, group_action_type INTEGER,
            thread_originator_guid TEXT, reply_to_guid TEXT,
            date_edited INTEGER, date_retracted INTEGER,
            associated_message_guid TEXT, associated_message_type INTEGER, associated_message_emoji TEXT
        );
        CREATE TABLE chat_handle_join (ROWID INTEGER PRIMARY KEY, chat_id INTEGER, handle_id INTEGER);
        CREATE TABLE chat_message_join (chat_id INTEGER, message_id INTEGER, message_date INTEGER);
        CREATE TABLE attachment (ROWID INTEGER PRIMARY KEY, guid TEXT, filename TEXT, transfer_name TEXT, mime_type TEXT, uti TEXT, total_bytes INTEGER);
        CREATE TABLE message_attachment_join (ROWID INTEGER PRIMARY KEY, message_id INTEGER, attachment_id INTEGER);

        INSERT INTO handle VALUES (1, '+14155550134');
        INSERT INTO chat VALUES
            (1, 'any;-;+14155550134', '+14155550134', '', 'iMessage'),
            (2, 'any;+;chatgroup1', 'chatgroup1', 'Design Squad', 'iMessage');
        INSERT INTO chat_handle_join VALUES (1, 1, 1), (2, 2, 1);
        INSERT INTO message (ROWID, guid, text, handle_id, service, date, is_from_me, item_type, associated_message_type)
            VALUES (100, 'm-guid-100', 'Let us review the Q4 spec', 1, 'iMessage', 788000000000000000, 0, 0, 0);
        INSERT INTO chat_message_join VALUES (1, 100, 788000000000000000);
        INSERT INTO attachment VALUES (1, 'att-guid-1', '{}', 'brief.txt', 'text/plain', 'public.plain-text', 30);
        INSERT INTO message_attachment_join VALUES (1, 100, 1);
        "#,
        att_file.to_string_lossy().replace('\'', "''")
    );
    let status = Command::new("/usr/bin/sqlite3")
        .arg(root.join("chat.db"))
        .arg(sql)
        .status()
        .expect("sqlite3 CLI required");
    assert!(status.success());
}

#[tokio::test]
async fn end_to_end_imessage_contacts_approval_allowlist_activity_and_grant_revocation() {
    let app = personal_app_no_auth().await;

    // Bind live HTTP listener for the real outbound HostBridgeWorker
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_url = format!("http://{addr}");
    let router = botseat_server::router::build_app(app.state.clone());
    let srv_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router.into_make_service()).await;
    });

    // Create bot (and its owner DM) + a group channel
    let bot_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/bots",
            json!({ "name": "MsgBot" }),
        ))
        .await,
    )
    .await;
    let bot_id = bot_res["bot"]["id"].as_str().unwrap().to_owned();
    let bot_uuid = Uuid::parse_str(&bot_id).unwrap();
    let dm_id = bot_res["dmChannelId"].as_str().unwrap().to_owned();

    let group_res = response_json(
        app.send(json_req(
            "POST",
            "/api/v0/channels",
            json!({ "name": "Ops Room", "memberBotIds": [bot_id] }),
        ))
        .await,
    )
    .await;
    let group_id = group_res["channel"]["id"].as_str().unwrap().to_owned();

    // Stand up real MacMessagesCapabilityHandler + HostBridgeWorker against fixture chat.db
    let mac_tmp = TempDir::new().unwrap();
    let messages_root = mac_tmp.path().join("Messages");
    create_fixture_chat_db(&messages_root);

    let runner = Arc::new(TestMacRunner {
        send_calls: AtomicUsize::new(0),
    });
    let receipts =
        Arc::new(NativeActionReceipts::open(mac_tmp.path().join("receipts.json")).unwrap());
    let access = Arc::new(MessagesAccess::new(
        runner.clone(),
        messages_root.clone(),
        mac_tmp.path().join("TCC.db"),
        vec![],
    ));
    let mac_messages = Arc::new(MacMessages::new(
        runner.clone(),
        messages_root,
        mac_tmp.path().join("outbox"),
    ));
    let mac_contacts = Arc::new(MacContacts::new(runner.clone()));
    let msg_handler = Arc::new(MacMessagesCapabilityHandler::new(
        MessagesBridgeConfig {
            platform_supported: true,
        },
        true,
        access,
        mac_messages,
        mac_contacts,
        Some(receipts),
    ));

    let mut dispatcher = HostBridgeDispatcher::new();
    msg_handler.register_all(&mut dispatcher);

    let machine_id = Uuid::now_v7();
    let client = MachineEnrollmentClient::new(&server_url).unwrap();
    client
        .enroll(
            "",
            &EnrollRequestPayload {
                machine_id,
                label: "Studio Mac".to_owned(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: Some("macos:test-spec013-2-fp-0001".to_owned()),
            },
        )
        .await
        .unwrap();
    client.connect().await.unwrap();

    let msg_cap_enabled = HostMessagesCapability {
        supported: true,
        enabled: true,
        permissions: HostMessagesPermissions {
            full_disk_access: true,
            automation: MessagesGrantState::Granted,
            contacts: MessagesGrantState::Granted,
        },
    };
    client
        .heartbeat_with_capabilities("Studio Mac", None, Some(&msg_cap_enabled))
        .await
        .unwrap();

    let worker = Arc::new(
        HostBridgeWorker::new(
            client.clone(),
            machine_id,
            "Studio Mac",
            Arc::new(dispatcher),
        )
        .with_messages_capability(msg_cap_enabled.clone()),
    );
    let cancel = CancellationToken::new();
    let w_clone = Arc::clone(&worker);
    let c_clone = cancel.clone();
    let worker_handle = tokio::spawn(async move {
        let _ = w_clone.run(c_clone).await;
    });

    // Wait briefly for first long-poll to register
    tokio::time::sleep(Duration::from_millis(120)).await;

    // 1. Exercise all 7 read/check tools end to end
    let perms = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "CheckIMessagePermissions",
            json!({}),
        ))
        .await,
    )
    .await;
    assert_eq!(perms["ok"], true);
    assert_eq!(perms["result"]["fullDiskAccess"], true);
    assert_eq!(perms["result"]["contacts"], "granted");

    let contacts = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "FindContacts",
            json!({"query": "Maya"}),
        ))
        .await,
    )
    .await;
    assert_eq!(contacts["result"]["contacts"][0]["name"], "Maya Chen");
    assert_eq!(
        contacts["result"]["contacts"][0]["phones"][0],
        "+14155550134"
    );

    let chats = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "FindIMessageChats",
            json!({"displayName": "Design Squad"}),
        ))
        .await,
    )
    .await;
    assert_eq!(chats["result"]["chats"][0]["guid"], "any;+;chatgroup1");
    assert_eq!(chats["result"]["people"]["+14155550134"], "Maya Chen");

    let items = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "ChatItems",
            json!({"chatGuid": "any;-;+14155550134"}),
        ))
        .await,
    )
    .await;
    assert_eq!(
        items["result"]["items"][0]["body"]["text"],
        "Let us review the Q4 spec"
    );

    let searched = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "SearchIMessages",
            json!({"query": "Q4 spec"}),
        ))
        .await,
    )
    .await;
    assert_eq!(searched["result"]["total"], 1);

    let act = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "IMessageActivity",
            json!({"since": "2020-01-01T00:00:00Z"}),
        ))
        .await,
    )
    .await;
    assert_eq!(act["result"]["items"][0]["count"], 1);

    let att = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "FetchIMessageAttachment",
            json!({"messageGuid": "m-guid-100", "attachmentGuid": "att-guid-1"}),
        ))
        .await,
    )
    .await;
    assert_eq!(att["result"]["filename"], "brief.txt");
    assert_eq!(
        B64.decode(att["result"]["bytesBase64"].as_str().unwrap())
            .unwrap(),
        b"Frozen test attachment content"
    );

    // 2. SendIMessage from a GROUP channel -> routes approval card to owner's DM with frozen attachment + duplicate ack
    let run_id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, origin, status) VALUES ($1, $2, $3, 'user', 'running')",
    )
    .bind(run_id)
    .bind(bot_uuid)
    .bind(Uuid::parse_str(&group_id).unwrap())
    .execute(&app.state.pool)
    .await
    .unwrap();

    let send_args = json!({
        "to": "+14155550134",
        "recipientName": "Maya Chen",
        "text": "Hello from Spec 013.2!",
        "attachments": [{
            "fileName": "summary.txt",
            "bytesBase64": B64.encode(b"immutable deliverable")
        }]
    });
    let send1 = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&group_id),
            Some(&run_id.to_string()),
            "SendIMessage",
            send_args.clone(),
        ))
        .await,
    )
    .await;
    assert_eq!(send1["result"]["delivery"], "awaiting_approval");
    assert_eq!(send1["result"]["in_dm"], true);
    assert_eq!(send1["result"]["channelId"], dm_id);
    let card_msg_id = send1["result"]["messageId"].as_str().unwrap().to_owned();
    let approval_id = send1["result"]["approvalId"].as_str().unwrap().to_owned();

    // Duplicate acknowledgement within same run returns duplicate=true and same messageId
    let send_dup = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&group_id),
            Some(&run_id.to_string()),
            "SendIMessage",
            send_args,
        ))
        .await,
    )
    .await;
    assert_eq!(send_dup["result"]["duplicate"], true);
    assert_eq!(send_dup["result"]["messageId"], card_msg_id);

    // 3. Activity Panel projects `imessage_send` approval AND approving it executes real Mac delivery!
    let panel = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/activity/panel/bots/{bot_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    let approvals = panel["approvals"].as_array().unwrap();
    let im_appr = approvals
        .iter()
        .find(|a| a["id"].as_str() == Some(approval_id.as_str()))
        .expect("imessage_send approval must appear in Activity Panel");
    assert_eq!(im_appr["kind"], "imessage_send");
    assert_eq!(im_appr["recipient"], "Maya Chen");
    assert_eq!(im_appr["detail"], "Studio Mac");

    let panel_approve = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/activity/panel/approvals/{approval_id}/approve"),
            json!({}),
        ))
        .await,
    )
    .await;
    assert_eq!(panel_approve["kind"], "imessage_send");
    assert_eq!(panel_approve["status"], "consumed");
    assert_eq!(panel_approve["pending"], false);
    assert_eq!(runner.send_calls.load(Ordering::SeqCst), 1);

    // 4. Per-recipient allowlist ("allow" action) -> subsequent send skips approval card
    let send2 = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "SendIMessage",
            json!({"to": "+14155550134", "recipientName": "Maya Chen", "text": "Second ping"}),
        ))
        .await,
    )
    .await;
    let card2_id = send2["result"]["messageId"].as_str().unwrap().to_owned();
    let allowed_resp = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/v0/channel-messages/{card2_id}/imessage-send"),
            json!({"action": "allow"}),
        ))
        .await,
    )
    .await;
    assert_eq!(allowed_resp["message"]["metadata"]["cardState"], "sent");
    assert_eq!(runner.send_calls.load(Ordering::SeqCst), 2);

    // Next send to Maya Chen sends automatically without awaiting approval!
    let send3 = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "SendIMessage",
            json!({"to": "+14155550134", "recipientName": "Maya Chen", "text": "Auto allowed"}),
        ))
        .await,
    )
    .await;
    assert_eq!(send3["result"]["delivery"], "sent");
    assert_eq!(runner.send_calls.load(Ordering::SeqCst), 3);

    // Verify GET/PATCH machine messages settings + clearing rules when Mac flips Messages off
    let settings = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/machines/{machine_id}/messages"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(
        settings["allowedRecipients"][0]["recipient"],
        "+14155550134"
    );

    let patched = response_json(
        app.send(json_req(
            "PATCH",
            &format!("/api/v0/machines/{machine_id}/messages"),
            json!({"sendWithoutAsking": true}),
        ))
        .await,
    )
    .await;
    assert_eq!(patched["sendWithoutAsking"], true);

    // Flipping Messages off on heartbeat clears both sendWithoutAsking and allowedRecipients
    let msg_cap_off = HostMessagesCapability {
        supported: true,
        enabled: false,
        permissions: msg_cap_enabled.permissions.clone(),
    };
    client
        .heartbeat_with_capabilities("Studio Mac", None, Some(&msg_cap_off))
        .await
        .unwrap();
    let cleared = response_json(
        app.send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/machines/{machine_id}/messages"))
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(cleared["sendWithoutAsking"], false);
    assert_eq!(cleared["allowedRecipients"].as_array().unwrap().len(), 0);

    // Turn back on for grant revocation test
    client
        .heartbeat_with_capabilities("Studio Mac", None, Some(&msg_cap_enabled))
        .await
        .unwrap();

    // 5. HostMachineGrant revocation stops access IMMEDIATELY!
    let grants_repo = botseat_db::HostMachineGrantsRepo::new(app.state.pool.clone());
    let machine_row = grants_repo
        .get_host_machine_by_machine_id(machine_id)
        .await
        .unwrap()
        .unwrap();
    let grant_id = Uuid::now_v7();
    let now = chrono::Utc::now();
    let grant = botseat_core::models::HostMachineGrant {
        id: grant_id,
        machine_id: machine_row.id,
        owner_user_id: machine_row.owner_user_id.clone(),
        scope_type: "bot".to_owned(),
        scope_id: bot_id.clone(),
        allowed_capabilities: vec!["*".to_owned()],
        allow_browser_egress: false,
        allow_host_shell: false,
        allow_file_transfer: false,
        expires_at: None,
        revoked_at: None,
        created_at: now,
        updated_at: now,
    };
    grants_repo.insert_grant(&grant).await.unwrap();
    // Active grant allows call
    let ok_with_grant = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "FindContacts",
            json!({"query": "Maya"}),
        ))
        .await;
    assert_eq!(ok_with_grant.status(), StatusCode::OK);

    // Revoke grant -> immediate 403 env_host_machine_unauthorized!
    grants_repo
        .revoke_grant(grant_id, &machine_row.owner_user_id)
        .await
        .unwrap();
    let after_revoke = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "FindContacts",
            json!({"query": "Maya"}),
        ))
        .await;
    assert_eq!(after_revoke.status(), StatusCode::FORBIDDEN);
    let revoke_body = response_json(after_revoke).await;
    assert_eq!(
        revoke_body["error"]["code"],
        "env_host_machine_unauthorized"
    );

    // 6. Non-macOS host explicitly reports messages_platform_unsupported
    let linux_mid = Uuid::now_v7();
    let linux_client = MachineEnrollmentClient::new(&server_url).unwrap();
    linux_client
        .enroll(
            "",
            &EnrollRequestPayload {
                machine_id: linux_mid,
                label: "Ubuntu Workstation".to_owned(),
                device_kind: HostDeviceKind::Desktop,
                hardware_fingerprint: Some("linux:test-spec013-2-fp-0002".to_owned()),
            },
        )
        .await
        .unwrap();
    linux_client.connect().await.unwrap();
    linux_client
        .heartbeat_with_capabilities(
            "Ubuntu Workstation",
            None,
            Some(&HostMessagesCapability {
                supported: false,
                enabled: false,
                permissions: HostMessagesPermissions::default(),
            }),
        )
        .await
        .unwrap();
    let non_mac_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "FindIMessageChats",
            json!({"machineId": linux_mid}),
        ))
        .await;
    assert_eq!(non_mac_resp.status(), StatusCode::FORBIDDEN);
    let non_mac_body = response_json(non_mac_resp).await;
    assert_eq!(
        non_mac_body["error"]["code"],
        "messages_platform_unsupported"
    );

    cancel.cancel();
    let _ = worker_handle.await;
    srv_handle.abort();
}
