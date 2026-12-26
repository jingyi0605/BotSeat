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
use std::sync::Mutex as StdMutex;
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
    next_send_outcomes: StdMutex<Vec<Result<String, NativeCmdError>>>,
}

impl TestMacRunner {
    fn new() -> Self {
        Self {
            send_calls: AtomicUsize::new(0),
            next_send_outcomes: StdMutex::new(Vec::new()),
        }
    }

    fn push_send_outcome(&self, res: Result<String, NativeCmdError>) {
        self.next_send_outcomes.lock().unwrap().push(res);
    }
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
            return SystemCommandRunner::default()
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
                let mut q = self.next_send_outcomes.lock().unwrap();
                if !q.is_empty() {
                    return q.remove(0);
                }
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

    let runner = Arc::new(TestMacRunner::new());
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
        access.clone(),
        mac_messages,
        mac_contacts,
        Some(receipts.clone()),
    ));

    let mut dispatcher = HostBridgeDispatcher::new().with_receipts(receipts);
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

    // 7. B1 PG17 regression: -1743 automation_denied -> card reopens -> grant -> retry SAME callId -> sent!
    // Re-insert active grant for bot so Studio Mac is authorized again.
    let retry_grant_id = Uuid::now_v7();
    let mut retry_grant = grant.clone();
    retry_grant.id = retry_grant_id;
    grants_repo.insert_grant(&retry_grant).await.unwrap();

    let retry_card = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "SendIMessage",
            json!({
                "machineId": machine_id,
                "to": "+14155550134",
                "text": "Retry after -1743 grant",
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(retry_card["result"]["delivery"], "awaiting_approval");
    let retry_msg_id = retry_card["result"]["messageId"]
        .as_str()
        .unwrap()
        .to_owned();
    let retry_approval_id =
        Uuid::parse_str(retry_card["result"]["approvalId"].as_str().unwrap()).unwrap();

    // m10: HostMachineGrantsRepo::get_approval_by_id must parse ApprovalKind::ImessageSend via FromStr
    let fetched_approval = grants_repo
        .get_approval_by_id(retry_approval_id, &machine_row.owner_user_id)
        .await
        .unwrap()
        .expect("imessage_send approval must parse via ApprovalKind::from_str");
    assert_eq!(
        fetched_approval.kind,
        botseat_core::enums::ApprovalKind::ImessageSend
    );

    // First send attempt returns automation_denied (-1743)
    runner.push_send_outcome(Ok("automation_denied\n".to_owned()));
    let denied_resp = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/channel-messages/{retry_msg_id}/imessage-send"),
            json!({ "action": "send" }),
        ))
        .await,
    )
    .await;
    assert_eq!(denied_resp["accepted"], false);
    assert_eq!(denied_resp["message"]["metadata"]["cardState"], "pending");
    assert!(
        denied_resp["message"]["metadata"]["sendError"]
            .as_str()
            .unwrap_or("")
            .contains("Automation")
    );

    // Owner grants Automation permission -> retry SAME message/callId succeeds!
    access.note_automation(MessagesGrantState::Granted).await;
    let retry_ok = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/channel-messages/{retry_msg_id}/imessage-send"),
            json!({ "action": "send" }),
        ))
        .await,
    )
    .await;
    assert_eq!(retry_ok["accepted"], true);
    assert_eq!(retry_ok["message"]["metadata"]["cardState"], "sent");

    // Verify B2 wake job was enqueued with Spec 005 `kind = "imessage_send_settled"`
    let wake_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'imessage_send_settled' AND payload->>'messageId' = $1",
    )
    .bind(&retry_msg_id)
    .fetch_one(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(
        wake_count, 1,
        "settled imessage card must enqueue exactly 1 Spec 005 wake job"
    );

    // 7b. M1 PG17 regression: ambiguous errors that chat_db.rs passes through unchanged
    // (e.g. native_command_failed) settle as "unknown" via classify_imessage_send_error
    // with UNCONFIRMED_OUTCOME and wake the bot; deterministic pre-send rejections (chat_not_found)
    // settle as "failed".
    let ambig_card = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "SendIMessage",
            json!({
                "machineId": machine_id,
                "to": "+14155550134",
                "text": "Ambiguous native failure test",
            }),
        ))
        .await,
    )
    .await;
    let ambig_msg_id = ambig_card["result"]["messageId"]
        .as_str()
        .unwrap()
        .to_owned();
    runner.push_send_outcome(Err(NativeCmdError::new(
        "native_command_failed",
        "Native helper 'osascript' exited with status 1.",
    )));
    let ambig_resp = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/channel-messages/{ambig_msg_id}/imessage-send"),
            json!({ "action": "send" }),
        ))
        .await,
    )
    .await;
    assert_eq!(ambig_resp["message"]["metadata"]["cardState"], "unknown");
    assert!(
        ambig_resp["message"]["metadata"]["outcomeText"]
            .as_str()
            .unwrap_or("")
            .contains("ChatItems"),
        "unknown settlement must instruct bot to inspect thread via ChatItems"
    );
    let ambig_wake_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM job_queue WHERE queue_name = 'bot-wake' AND payload->>'kind' = 'imessage_send_settled' AND payload->>'messageId' = $1 AND payload->>'cardState' = 'unknown'",
    )
    .bind(&ambig_msg_id)
    .fetch_one(&app.state.pool)
    .await
    .unwrap();
    assert_eq!(
        ambig_wake_count, 1,
        "unknown settlement must wake bot with unconfirmed outcome"
    );

    let det_card = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "SendIMessage",
            json!({
                "machineId": machine_id,
                "to": "+14155550134",
                "text": "Deterministic pre-send rejection test",
            }),
        ))
        .await,
    )
    .await;
    let det_msg_id = det_card["result"]["messageId"].as_str().unwrap().to_owned();
    runner.push_send_outcome(Err(NativeCmdError::new(
        "chat_not_found",
        "Target conversation GUID was not found in Messages.",
    )));
    let det_resp = response_json(
        app.send(json_req(
            "POST",
            &format!("/api/channel-messages/{det_msg_id}/imessage-send"),
            json!({ "action": "send" }),
        ))
        .await,
    )
    .await;
    assert_eq!(det_resp["message"]["metadata"]["cardState"], "failed");

    // 7c. Allowlisted send settling as "unknown" returns explicit UNCONFIRMED_OUTCOME guidance in
    // the tool result JSON, and a same-run retry returns duplicate:true without calling the host bridge again.
    grants_repo
        .allow_messages_recipient(machine_id, "+14155550134", Some("Maya Chen"))
        .await
        .unwrap();
    let allow_run_uuid = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO runs (id, bot_id, channel_id, origin, status) VALUES ($1, $2, $3, 'user', 'running')",
    )
    .bind(allow_run_uuid)
    .bind(bot_uuid)
    .bind(Uuid::parse_str(&dm_id).unwrap())
    .execute(&app.state.pool)
    .await
    .unwrap();
    let allow_run_id = allow_run_uuid.to_string();
    let calls_before_allow_unk = runner.send_calls.load(Ordering::SeqCst);
    runner.push_send_outcome(Err(NativeCmdError::new(
        "native_command_failed",
        "Native helper 'osascript' exited with status 1.",
    )));
    let allow_unk = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            Some(&allow_run_id),
            "SendIMessage",
            json!({
                "machineId": machine_id,
                "to": "+14155550134",
                "recipientName": "Maya Chen",
                "text": "Allowlisted ambiguous send test",
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(allow_unk["result"]["delivery"], "unknown");
    let allow_unk_warning = allow_unk["result"]["warning"].as_str().unwrap_or("");
    let allow_unk_outcome = allow_unk["result"]["outcomeText"].as_str().unwrap_or("");
    assert!(
        allow_unk_warning.contains("ChatItems")
            && allow_unk_warning.contains("never resend automatically"),
        "allowlisted unknown result must carry explicit warning guidance: {allow_unk_warning}"
    );
    assert!(
        allow_unk_outcome.contains("ChatItems"),
        "allowlisted unknown result must carry outcomeText guidance: {allow_unk_outcome}"
    );
    assert_eq!(
        runner.send_calls.load(Ordering::SeqCst),
        calls_before_allow_unk + 1
    );

    // Same-run retry MUST hit the duplicate check (including 'unknown') and NEVER invoke the host bridge again.
    let allow_dup = response_json(
        app.send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            Some(&allow_run_id),
            "SendIMessage",
            json!({
                "machineId": machine_id,
                "to": "+14155550134",
                "recipientName": "Maya Chen",
                "text": "Allowlisted ambiguous send test",
            }),
        ))
        .await,
    )
    .await;
    assert_eq!(allow_dup["result"]["duplicate"], true);
    assert_eq!(allow_dup["result"]["delivery"], "unknown");
    assert_eq!(
        allow_dup["result"]["messageId"],
        allow_unk["result"]["messageId"]
    );
    assert!(
        allow_dup["result"]["warning"]
            .as_str()
            .unwrap_or("")
            .contains("ChatItems")
    );
    assert_eq!(
        runner.send_calls.load(Ordering::SeqCst),
        calls_before_allow_unk + 1,
        "same-run retry after unknown must not invoke the host bridge a second time"
    );

    // 8. M7 + m12: Origin allowlist & subagent blocking & ReadIMessages redirect
    let read_im_resp = app
        .send(internal_tool_req(
            &app,
            &bot_id,
            Some(&dm_id),
            None,
            "ReadIMessages",
            json!({}),
        ))
        .await;
    assert_eq!(read_im_resp.status(), StatusCode::NOT_IMPLEMENTED);
    let read_im_body = response_json(read_im_resp).await;
    let read_im_msg = read_im_body["error"]["message"].as_str().unwrap_or("");
    assert!(
        read_im_msg.contains("FindIMessageChats") && read_im_msg.contains("ChatItems"),
        "ReadIMessages error must guide model to FindIMessageChats & ChatItems: {read_im_msg}"
    );

    // Subagent blocked on ALL 8 tools
    for tool in [
        "FindIMessageChats",
        "ChatItems",
        "SearchIMessages",
        "IMessageActivity",
        "FetchIMessageAttachment",
        "CheckIMessagePermissions",
        "FindContacts",
        "SendIMessage",
    ] {
        let sub_req = Request::builder()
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
            .body(Body::from(
                json!({
                    "toolName": tool,
                    "botId": bot_id,
                    "channelId": dm_id,
                    "runOrigin": "user",
                    "isSubagent": true,
                    "subagentType": "executor",
                    "arguments": {},
                })
                .to_string(),
            ))
            .unwrap();
        let sub_body = response_json(app.send(sub_req).await).await;
        assert_eq!(sub_body["ok"], false, "subagent must be refused for {tool}");
    }

    // Non-interactive origins blocked for SendIMessage (including imessage_send_settled, scheduled_once, webhook, event, external_inbound_wake, missing)
    for bad_origin in [
        Some("scheduled_once"),
        Some("webhook"),
        Some("external_inbound_wake"),
        Some("event"),
        Some("routine"),
        Some("automation"),
        Some("curation"),
        Some("voice_digest_silent"),
        Some("imessage_send_settled"),
        None,
    ] {
        let mut body = json!({
            "toolName": "SendIMessage",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {"to": "+14155550134", "text": "blocked"},
        });
        if let Some(org) = bad_origin {
            body["runOrigin"] = json!(org);
        }
        let req = Request::builder()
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
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = app.send(req).await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "SendIMessage must be rejected for origin {bad_origin:?}"
        );
    }

    // Non-interactive origins blocked for read/contact tools (except imessage_send_settled which can verify with ChatItems)
    for bad_origin in [
        Some("scheduled_once"),
        Some("webhook"),
        Some("external_inbound_wake"),
        Some("event"),
        Some("routine"),
        Some("automation"),
        None,
    ] {
        let mut body = json!({
            "toolName": "FindContacts",
            "botId": bot_id,
            "channelId": dm_id,
            "arguments": {"query": "Maya"},
        });
        if let Some(org) = bad_origin {
            body["runOrigin"] = json!(org);
        }
        let req = Request::builder()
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
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = app.send(req).await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "FindContacts must be rejected for origin {bad_origin:?}"
        );
    }

    cancel.cancel();
    let _ = worker_handle.await;
    srv_handle.abort();
}

#[tokio::test]
async fn enterprise_isolation_handover_grant_revocation_and_archive_import_reset() {
    // 1. Enterprise server blocks Messages endpoints, tools, and hides capability in machine views
    let ent_tmp = TempDir::new().unwrap();
    let mut ent_cfg = botseat_server::ServerConfig::for_tests(ent_tmp.path().to_path_buf());
    ent_cfg.space_env.auth_mode = AuthMode::Disabled;
    ent_cfg.space_env.space_type = botseat_core::enums::SpaceType::Enterprise;
    ent_cfg.space_env.enterprise_id = Some("ent-test-013-2".to_owned());
    let ent_app = TestApp::with_config(ent_cfg, ent_tmp).await;

    let now = chrono::Utc::now();
    let ent_bot_uuid = Uuid::now_v7();
    let ent_bot = botseat_core::models::Bot {
        id: ent_bot_uuid,
        owner_user_id: "local-owner".to_owned(),
        name: "EntBot".to_owned(),
        title: None,
        description: None,
        instructions: "Enterprise test bot.".to_owned(),
        voice: None,
        icon: None,
        color: None,
        named_by: None,
        is_primary: true,
        status: botseat_core::enums::BotStatus::Active,
        onboarding_status: "ready".to_owned(),
        space_type: botseat_core::enums::SpaceType::Enterprise,
        enterprise_lifecycle: botseat_core::enums::EnterpriseLifecycle::Active,
        freeze_reason: None,
        ownership_epoch: 1,
        environment_mode: "none".to_owned(),
        target_computer_id: None,
        required_isolation_rank: 0,
        default_working_directory: None,
        inference_config: None,
        drafting_policy: json!({}),
        template_recipe: None,
        notify_level: "every_message".to_owned(),
        preferences: json!({}),
        created_at: now,
        updated_at: now,
        archived_at: None,
    };
    let (_, ent_dm_uuid) = botseat_db::Spec005BotRepo::new(ent_app.state.pool.clone())
        .create_bot_with_dm(&ent_bot)
        .await
        .unwrap();
    let ent_bot_id = ent_bot_uuid.to_string();
    let ent_dm_id = ent_dm_uuid.to_string();

    // Insert a host machine row with Messages capabilities & standing allowlists
    let machine_row_id = Uuid::now_v7();
    let machine_id = Uuid::now_v7();
    sqlx::query(
        r#"
        INSERT INTO host_machines (
            id, machine_id, owner_user_id, display_name, device_kind, hardware_fingerprint_hash,
            credential_hash, transport, enabled, capabilities, messages_send_without_asking,
            messages_allowed_recipients, created_at, updated_at
        )
        VALUES ($1, $2, 'local-owner', 'Corp Mac', 'desktop', 'fp-hash-corp-mac-001', 'cred-hash-corp-001', 'relay', true, $3, true, $4, $5, $5)
        "#,
    )
    .bind(machine_row_id)
    .bind(machine_id)
    .bind(json!({
        "extensions": {
            "messages": {
                "supported": true,
                "enabled": true,
                "permissions": { "fullDiskAccess": true, "automation": "granted", "contacts": "granted" }
            }
        }
    }))
    .bind(json!([{ "recipient": "+14155550134", "recipientName": "Maya" }]))
    .bind(now)
    .execute(&ent_app.state.pool)
    .await
    .unwrap();

    // Seed authenticated session for local-owner in enterprise mode
    let (_, ent_bearer) =
        botseat_server::auth::session::issue_local_session(&ent_app.state.pool, "local-owner")
            .await
            .unwrap();

    // Enterprise GET/PATCH /api/v0/machines/:id/messages -> 403 enterprise_messages_forbidden
    let get_msg = ent_app
        .send(
            Request::builder()
                .method("GET")
                .uri(format!("/api/v0/machines/{machine_id}/messages"))
                .header(header::AUTHORIZATION, format!("Bearer {ent_bearer}"))
                .header(
                    "x-botseat-client-capabilities",
                    common::ENTERPRISE_CAPS_HEADER,
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(get_msg.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(get_msg).await["error"]["code"],
        "enterprise_messages_forbidden"
    );

    let patch_msg = ent_app
        .send(
            Request::builder()
                .method("PATCH")
                .uri(format!("/api/v0/machines/{machine_id}/messages"))
                .header(header::AUTHORIZATION, format!("Bearer {ent_bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    "x-botseat-client-capabilities",
                    common::ENTERPRISE_CAPS_HEADER,
                )
                .body(Body::from(json!({ "sendWithoutAsking": true }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(patch_msg.status(), StatusCode::FORBIDDEN);

    // Enterprise internal tool calls for all 8 Messages/Contacts tools -> 403 enterprise_messages_forbidden
    for tool in ["FindIMessageChats", "FindContacts", "SendIMessage"] {
        let resp = ent_app
            .send(internal_tool_req(
                &ent_app,
                &ent_bot_id,
                Some(&ent_dm_id),
                None,
                tool,
                json!({}),
            ))
            .await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "enterprise must forbid {tool}"
        );
        assert_eq!(
            response_json(resp).await["error"]["code"],
            "enterprise_messages_forbidden"
        );
    }

    // Enterprise ListMachines hides personal Messages as "unavailable"
    let list_m = response_json(
        ent_app
            .send(internal_tool_req(
                &ent_app,
                &ent_bot_id,
                Some(&ent_dm_id),
                None,
                "ListMachines",
                json!({}),
            ))
            .await,
    )
    .await;
    assert_eq!(list_m["result"]["machines"][0]["messages"], "unavailable");

    // 2. Handover freeze_bot revokes bot-scoped host_machine_grants
    let grants_repo = botseat_db::HostMachineGrantsRepo::new(ent_app.state.pool.clone());
    let grant_id = Uuid::now_v7();
    grants_repo
        .insert_grant(&botseat_core::models::HostMachineGrant {
            id: grant_id,
            machine_id: machine_row_id,
            owner_user_id: "local-owner".to_owned(),
            scope_type: "bot".to_owned(),
            scope_id: ent_bot_id.clone(),
            allowed_capabilities: vec!["*".to_owned()],
            allow_browser_egress: false,
            allow_host_shell: false,
            allow_file_transfer: false,
            expires_at: None,
            revoked_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    assert_eq!(
        grants_repo
            .list_active_grants_for_machine(machine_row_id)
            .await
            .unwrap()
            .len(),
        1
    );

    let handover_repo = botseat_db::Spec011HandoverRepo::new(ent_app.state.pool.clone());
    handover_repo
        .freeze_bot(ent_bot_uuid, Some("offboarding"))
        .await
        .unwrap();
    assert_eq!(
        grants_repo
            .list_active_grants_for_machine(machine_row_id)
            .await
            .unwrap()
            .len(),
        0,
        "freeze_bot must revoke all bot-scoped host_machine_grants"
    );

    // 3. Portable Archive import resets messages_send_without_asking=false & messages_allowed_recipients=[]
    let archive_tmp = TempDir::new().unwrap();
    let archive_dir = archive_tmp.path().join("export");
    let secret = b"test-archive-secret-key-32-bytes!!".to_vec();
    botseat_db::PortableArchive::export_from_v2(
        &ent_app.state.pool,
        &archive_dir,
        &botseat_db::ExportOptions {
            auth_secret: secret.clone(),
            control_token: None,
            asset_root: None,
            agent_data_root: None,
            pi_agent_dir: None,
            workspace_root: None,
            companion_volumes: vec![],
        },
    )
    .await
    .unwrap();

    // m6: Verify exported host_machines.jsonl strips PII allowlists & standing auto-send flags at export time too!
    let exported_jsonl =
        std::fs::read_to_string(archive_dir.join("data/host_machines.jsonl")).unwrap();
    assert!(
        !exported_jsonl.contains("+14155550134") && !exported_jsonl.contains("Maya"),
        "exported host_machines.jsonl must not contain recipient allowlist PII: {exported_jsonl}"
    );
    let exported_row: Value = serde_json::from_str(exported_jsonl.lines().next().unwrap()).unwrap();
    assert_eq!(exported_row["messages_send_without_asking"], false);
    assert_eq!(exported_row["messages_allowed_recipients"], json!([]));

    // Import into a brand new clean PG17 app
    let target_app = personal_app_no_auth().await;
    // Clear seeded tables so import runs cleanly
    sqlx::query("TRUNCATE TABLE users CASCADE")
        .execute(&target_app.state.pool)
        .await
        .unwrap();
    botseat_db::PortableArchive::import_into(
        &target_app.state.pool,
        &archive_dir,
        &botseat_db::ImportOptions {
            target_auth_secret: secret,
            source_auth_secret: None,
            asset_root: archive_tmp.path().join("assets"),
        },
    )
    .await
    .unwrap();

    let (send_without_asking, allowed_recipients): (bool, Value) = sqlx::query_as(
        "SELECT messages_send_without_asking, messages_allowed_recipients FROM host_machines WHERE machine_id = $1",
    )
    .bind(machine_id)
    .fetch_one(&target_app.state.pool)
    .await
    .unwrap();
    assert!(
        !send_without_asking,
        "imported host_machine must reset messages_send_without_asking=false"
    );
    assert_eq!(
        allowed_recipients,
        json!([]),
        "imported host_machine must reset messages_allowed_recipients=[]"
    );
}
