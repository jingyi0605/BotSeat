use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_plugins::connectors::find_builtin_manifest;
use botseat_plugins::connectors::slack::{
    SLACK_POLL_EVENTS_TOOL, SlackAccount, SlackApiClient, SlackInboundEvents,
    SlackXoxcBootstrapOutcome, bootstrap_xoxc_from_xoxd, dispatch_slack_tool,
    slack_tool_descriptors, spawn_slack_watcher, validate_slack_credentials,
};
use botseat_plugins::host_gate::{
    ToolInvocationContext, enforce_tool_invocation_gate, filter_bot_visible_tools,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

#[derive(Clone)]
struct MockSlackState {
    base_ws_url: String,
    expected_xoxc: String,
    expected_xoxd: String,
    allow_rtm: Arc<AtomicBool>,
    expired: Arc<AtomicBool>,
    posted_messages: Arc<Mutex<Vec<Value>>>,
    reactions: Arc<Mutex<Vec<Value>>>,
    history_messages: Arc<Mutex<Vec<Value>>>,
    history_calls: Arc<AtomicUsize>,
    rtm_push_tx: Arc<Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>>,
}

fn check_auth(headers: &HeaderMap, st: &MockSlackState) -> Result<(), (StatusCode, Json<Value>)> {
    if st.expired.load(Ordering::SeqCst) {
        return Err((
            StatusCode::OK,
            Json(json!({ "ok": false, "error": "invalid_auth" })),
        ));
    }
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let cookie = headers
        .get("cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {}", st.expected_xoxc)
        || !cookie.contains(&format!("d={}", st.expected_xoxd))
    {
        return Err((
            StatusCode::OK,
            Json(json!({ "ok": false, "error": "invalid_auth" })),
        ));
    }
    Ok(())
}

async fn handle_auth_test(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "team_id": "T01234567",
            "team": "BotSeat Lab",
            "user_id": "U000SELF01",
            "user": "jackson",
            "url": "https://botseat-lab.slack.com/"
        })),
    )
}

async fn handle_rtm_connect(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    if !st.allow_rtm.load(Ordering::SeqCst) {
        return (
            StatusCode::OK,
            Json(json!({ "ok": false, "error": "not_allowed_token_type" })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "url": format!("{}/rtm", st.base_ws_url),
            "self": { "id": "U000SELF01" },
            "team": { "id": "T01234567" }
        })),
    )
}

async fn handle_rtm_ws(
    State(st): State<MockSlackState>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| drive_rtm_ws(socket, st))
}

async fn drive_rtm_ws(mut socket: WebSocket, st: MockSlackState) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    *st.rtm_push_tx.lock().await = Some(tx);
    let _ = socket
        .send(AxumWsMsg::Text(json!({"type": "hello"}).to_string().into()))
        .await;
    while let Some(msg) = rx.recv().await {
        if socket.send(AxumWsMsg::Text(msg.into())).await.is_err() {
            break;
        }
    }
}

async fn handle_conversations_list(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "channels": [
                {
                    "id": "C0123456789",
                    "name": "general",
                    "is_channel": true,
                    "is_private": false,
                    "is_im": false,
                    "is_mpim": false,
                    "is_member": true,
                    "topic": { "value": "Team updates" },
                    "purpose": { "value": "General announcements" }
                },
                {
                    "id": "D0987654321",
                    "user": "U0111ALICE",
                    "is_channel": false,
                    "is_private": false,
                    "is_im": true,
                    "is_mpim": false,
                    "is_member": true
                }
            ],
            "response_metadata": { "next_cursor": "" }
        })),
    )
}

async fn handle_users_list(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "members": [
                {
                    "id": "U0111ALICE",
                    "name": "alice",
                    "real_name": "Alice Chen",
                    "profile": { "display_name": "alice.c", "email": "alice@example.com" },
                    "is_bot": false,
                    "deleted": false
                },
                {
                    "id": "U000SELF01",
                    "name": "jackson",
                    "real_name": "Jackson",
                    "profile": { "display_name": "jackson", "email": "jackson@example.com" },
                    "is_bot": false,
                    "deleted": false
                }
            ]
        })),
    )
}

async fn handle_conversations_history(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    st.history_calls.fetch_add(1, Ordering::SeqCst);
    let ch = q.get("channel").cloned().unwrap_or_default();
    let oldest = q.get("oldest").cloned();
    let all = st.history_messages.lock().await;
    let filtered: Vec<Value> = all
        .iter()
        .filter(|m| m.get("channel").and_then(Value::as_str) == Some(ch.as_str()))
        .filter(|m| {
            let Some(ref o) = oldest else { return true };
            m.get("ts").and_then(Value::as_str).unwrap_or("") > o.as_str()
        })
        .cloned()
        .collect();
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "messages": filtered })),
    )
}

async fn handle_conversations_replies(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "messages": [
                { "ts": "1700000001.000100", "user": "U0111ALICE", "text": "Parent" },
                { "ts": "1700000002.000100", "thread_ts": "1700000001.000100", "user": "U0111ALICE", "text": "Reply 1" }
            ]
        })),
    )
}

async fn handle_search_messages(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    let query = q.get("query").cloned().unwrap_or_default();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "query": query,
            "messages": {
                "total": 1,
                "matches": [
                    { "channel": { "id": "C0123456789", "name": "general" }, "ts": "1700000001.000100", "text": "Quarterly launch plan" }
                ]
            }
        })),
    )
}

async fn handle_post_message(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    st.posted_messages.lock().await.push(body.clone());
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "channel": body["channel"],
            "ts": "1700000999.000100",
            "message": { "text": body["text"] }
        })),
    )
}

async fn handle_reaction(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    st.reactions.lock().await.push(body);
    (StatusCode::OK, Json(json!({ "ok": true })))
}

async fn handle_bootstrap_client(
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    let cookie = headers
        .get("cookie")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !cookie.contains("d=xoxd-bootstrap-cookie-999") {
        return (StatusCode::UNAUTHORIZED, "unauthorized".to_owned());
    }
    if q.get("domain").map(String::as_str) == Some("single.slack.com") {
        return (
            StatusCode::OK,
            r#"<html><script>var boot_data={"api_token":"xoxc-single-token-123456789","team_id":"T11111111","team_name":"Single Corp","team_domain":"single"};</script></html>"#.to_owned(),
        );
    }
    (
        StatusCode::OK,
        json!({
            "teams": {
                "T11111111": { "name": "Alpha Team", "domain": "alpha", "token": "xoxc-alpha-token-123456789" },
                "T22222222": { "name": "Beta Team", "domain": "beta", "token": "xoxc-beta-token-987654321" }
            }
        })
        .to_string(),
    )
}

async fn start_mock_slack_server(
    allow_rtm: bool,
) -> (String, MockSlackState, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_http = format!("http://{addr}");
    let base_ws = format!("ws://{addr}");
    let st = MockSlackState {
        base_ws_url: base_ws,
        expected_xoxc: "xoxc-test-token-123456789".to_owned(),
        expected_xoxd: "xoxd-test-cookie-987654321".to_owned(),
        allow_rtm: Arc::new(AtomicBool::new(allow_rtm)),
        expired: Arc::new(AtomicBool::new(false)),
        posted_messages: Arc::new(Mutex::new(Vec::new())),
        reactions: Arc::new(Mutex::new(Vec::new())),
        history_messages: Arc::new(Mutex::new(vec![json!({
            "channel": "C0123456789",
            "ts": "1700000001.000100",
            "user": "U0111ALICE",
            "text": "Old history message"
        })])),
        history_calls: Arc::new(AtomicUsize::new(0)),
        rtm_push_tx: Arc::new(Mutex::new(None)),
    };
    let app = Router::new()
        .route("/api/auth.test", post(handle_auth_test))
        .route("/api/rtm.connect", get(handle_rtm_connect))
        .route("/rtm", get(handle_rtm_ws))
        .route("/api/conversations.list", get(handle_conversations_list))
        .route("/api/users.list", get(handle_users_list))
        .route(
            "/api/conversations.history",
            get(handle_conversations_history),
        )
        .route(
            "/api/conversations.replies",
            get(handle_conversations_replies),
        )
        .route("/api/search.messages", get(handle_search_messages))
        .route("/api/chat.postMessage", post(handle_post_message))
        .route("/api/reactions.add", post(handle_reaction))
        .route("/api/reactions.remove", post(handle_reaction))
        .route("/client", get(handle_bootstrap_client))
        .with_state(st.clone());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (base_http, st, handle)
}

#[tokio::test]
async fn slack_tools_rtm_wake_host_gate_readonly_and_expiry() {
    let (base_http, st, srv_handle) = start_mock_slack_server(true).await;
    let td = tempfile::tempdir().unwrap();
    let creds = validate_slack_credentials(&st.expected_xoxc, &st.expected_xoxd).unwrap();
    let client = SlackApiClient::new(creds, Some(format!("{base_http}/api"))).unwrap();
    let inbound = Arc::new(SlackInboundEvents::open(td.path()).unwrap());
    let watcher = spawn_slack_watcher(
        client.clone(),
        Arc::clone(&inbound),
        td.path().to_path_buf(),
        Duration::from_millis(120),
    );
    let account = SlackAccount::new(
        "01960000-0000-7000-8000-000000000108".to_owned(),
        false,
        client,
        Arc::clone(&inbound),
        watcher,
    );

    // 1. Host-only isolation: slack_poll_events MUST NEVER be visible to Bots
    let manifest = find_builtin_manifest("slack-stealth").expect("slack-stealth manifest");
    let conn_def = &manifest.connections[0];
    let all_tools = slack_tool_descriptors(false);
    let bot_visible = filter_bot_visible_tools(Some(conn_def), &all_tools);
    assert_eq!(bot_visible.len(), 10);
    assert!(bot_visible.iter().all(|t| t.name != SLACK_POLL_EVENTS_TOOL));
    assert!(
        enforce_tool_invocation_gate(
            Some(conn_def),
            &all_tools,
            SLACK_POLL_EVENTS_TOOL,
            ToolInvocationContext::BotAgent
        )
        .is_err()
    );

    // 2. Exercise all 10 Bot-visible tools
    let me = dispatch_slack_tool(&account, "channels_me", &json!({}))
        .await
        .unwrap();
    assert_eq!(me["structuredContent"]["teamId"], "T01234567");
    let ak = me["structuredContent"]["subscription_account_key"]
        .as_str()
        .unwrap();
    assert_eq!(ak.len(), 24);

    let list = dispatch_slack_tool(&account, "channels_list", &json!({}))
        .await
        .unwrap();
    assert_eq!(
        list["structuredContent"]["channels"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let users = dispatch_slack_tool(&account, "users_search", &json!({ "query": "alice" }))
        .await
        .unwrap();
    assert_eq!(users["structuredContent"]["users"][0]["id"], "U0111ALICE");

    let hist = dispatch_slack_tool(
        &account,
        "conversations_history",
        &json!({ "channel_id": "C0123456789" }),
    )
    .await
    .unwrap();
    assert_eq!(
        hist["structuredContent"]["messages"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let replies = dispatch_slack_tool(
        &account,
        "conversations_replies",
        &json!({ "channel_id": "C0123456789", "thread_ts": "1700000001.000100" }),
    )
    .await
    .unwrap();
    assert_eq!(
        replies["structuredContent"]["messages"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let search = dispatch_slack_tool(
        &account,
        "conversations_search_messages",
        &json!({ "search_query": "launch", "filter_in_channel": "general" }),
    )
    .await
    .unwrap();
    assert_eq!(search["structuredContent"]["query"], "launch in:general");

    let sent = dispatch_slack_tool(
        &account,
        "conversations_add_message",
        &json!({ "channel_id": "C0123456789", "payload": "Hello Slack!", "thread_ts": "1700000001.000100" }),
    )
    .await
    .unwrap();
    assert_eq!(sent["isError"], false);
    assert_eq!(st.posted_messages.lock().await.len(), 1);

    let react_add = dispatch_slack_tool(
        &account,
        "reactions_add",
        &json!({ "channel_id": "C0123456789", "timestamp": "1700000001.000100", "emoji": ":thumbsup:" }),
    )
    .await
    .unwrap();
    assert_eq!(react_add["isError"], false);

    let react_rm = dispatch_slack_tool(
        &account,
        "reactions_remove",
        &json!({ "channel_id": "C0123456789", "timestamp": "1700000001.000100", "emoji": "thumbsup" }),
    )
    .await
    .unwrap();
    assert_eq!(react_rm["isError"], false);
    assert_eq!(st.reactions.lock().await.len(), 2);

    // 3. Wait for RTM WebSocket connection, then push both a self-authored message (ignored)
    //    and a real incoming DM message (delivered immediately via slack_poll_events)
    for _ in 0..30 {
        if st.rtm_push_tx.lock().await.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let tx = st.rtm_push_tx.lock().await.clone().expect("RTM connected");
    // Self message -> must be filtered out
    tx.send(
        json!({
            "type": "message",
            "channel": "D0987654321",
            "user": "U000SELF01",
            "text": "my own echo",
            "ts": "1700000100.000100"
        })
        .to_string(),
    )
    .unwrap();
    // Real peer DM message -> must wake slack_poll_events
    tx.send(
        json!({
            "type": "message",
            "channel": "D0987654321",
            "user": "U0111ALICE",
            "text": "Urgent DM from Alice",
            "ts": "1700000101.000200"
        })
        .to_string(),
    )
    .unwrap();

    let poll_res = dispatch_slack_tool(
        &account,
        SLACK_POLL_EVENTS_TOOL,
        &json!({ "waitSeconds": 3 }),
    )
    .await
    .unwrap();
    let events = poll_res["structuredContent"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["resourceId"], "D0987654321");
    assert_eq!(events[0]["actor"], "U0111ALICE");
    assert_eq!(events[0]["text"], "Urgent DM from Alice");
    assert_eq!(events[0]["payload"]["isDm"], true);

    // 4. Simulate session expiry -> tool returns structured slack_session_expired AND wakes poll
    st.expired.store(true, Ordering::SeqCst);
    let exp_res = dispatch_slack_tool(&account, "channels_list", &json!({}))
        .await
        .unwrap();
    assert_eq!(exp_res["isError"], true);
    assert_eq!(
        exp_res["structuredContent"]["errorCode"],
        "slack_session_expired"
    );
    assert_eq!(exp_res["structuredContent"]["sessionExpired"], true);

    let poll_exp = dispatch_slack_tool(
        &account,
        SLACK_POLL_EVENTS_TOOL,
        &json!({ "cursor": 1, "waitSeconds": 2 }),
    )
    .await
    .unwrap();
    assert_eq!(poll_exp["isError"], true);
    assert_eq!(poll_exp["structuredContent"]["sessionExpired"], true);

    account.close();
    srv_handle.abort();
}

#[tokio::test]
async fn slack_polling_fallback_seeds_watermark_without_replaying_old_history() {
    let (base_http, st, srv_handle) = start_mock_slack_server(false).await;
    let td = tempfile::tempdir().unwrap();
    let creds = validate_slack_credentials(&st.expected_xoxc, &st.expected_xoxd).unwrap();
    let client = SlackApiClient::new(creds, Some(format!("{base_http}/api"))).unwrap();
    let inbound = Arc::new(SlackInboundEvents::open(td.path()).unwrap());
    let watcher = spawn_slack_watcher(
        client.clone(),
        Arc::clone(&inbound),
        td.path().to_path_buf(),
        Duration::from_millis(120),
    );
    let account = SlackAccount::new(
        "01960000-0000-7000-8000-000000000109".to_owned(),
        true,
        client,
        Arc::clone(&inbound),
        watcher,
    );

    // Read-only mode blocks write tools
    let ro_err = dispatch_slack_tool(
        &account,
        "conversations_add_message",
        &json!({ "channel_id": "C0123456789", "payload": "blocked" }),
    )
    .await
    .unwrap_err();
    assert_eq!(ro_err.code(), "slack_read_only");

    // Wait for cold watermark seeding pass
    for _ in 0..30 {
        if st.history_calls.load(Ordering::SeqCst) >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Cold start MUST NOT emit the historical message "Old history message"
    let cold_poll = dispatch_slack_tool(
        &account,
        SLACK_POLL_EVENTS_TOOL,
        &json!({ "waitSeconds": 0 }),
    )
    .await
    .unwrap();
    assert!(
        cold_poll["structuredContent"]["events"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Now push a genuinely new message -> polling fallback must emit it
    st.history_messages.lock().await.push(json!({
        "channel": "C0123456789",
        "ts": "1700000555.000100",
        "user": "U0111ALICE",
        "text": "Fresh channel message after seed"
    }));
    let live_poll = dispatch_slack_tool(
        &account,
        SLACK_POLL_EVENTS_TOOL,
        &json!({ "waitSeconds": 3 }),
    )
    .await
    .unwrap();
    let events = live_poll["structuredContent"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["resourceId"], "C0123456789");
    assert_eq!(events[0]["text"], "Fresh channel message after seed");

    // Verify watch-watermarks.json contains ZERO secrets
    let wm_raw = std::fs::read_to_string(td.path().join("watch-watermarks.json")).unwrap();
    assert!(!wm_raw.contains("xoxc-"));
    assert!(!wm_raw.contains("xoxd-"));

    account.close();
    srv_handle.abort();
}

#[tokio::test]
async fn slack_bootstrap_xoxc_from_xoxd_supports_multi_workspace_selection_without_token_leak() {
    let (base_http, _st, srv_handle) = start_mock_slack_server(false).await;

    // Multi-workspace returns SelectWorkspace with ZERO tokens in SlackDiscoveredWorkspace
    let multi = bootstrap_xoxc_from_xoxd("xoxd-bootstrap-cookie-999", None, &[], Some(&base_http))
        .await
        .unwrap();
    match multi {
        SlackXoxcBootstrapOutcome::SelectWorkspace(list) => {
            assert_eq!(list.len(), 2);
            let json_str = serde_json::to_string(&list).unwrap();
            assert!(!json_str.contains("xoxc-"));
            assert!(!json_str.contains("xoxd-"));
        }
        other => panic!("Expected SelectWorkspace, got {other:?}"),
    }

    // Selecting a specific workspace resolves cleanly in memory
    let resolved = bootstrap_xoxc_from_xoxd(
        "xoxd-bootstrap-cookie-999",
        Some("beta.slack.com"),
        &[],
        Some(&base_http),
    )
    .await
    .unwrap();
    match resolved {
        SlackXoxcBootstrapOutcome::Resolved(res) => {
            assert_eq!(res.workspace.team_id, "T22222222");
            assert_eq!(res.workspace.domain, "beta.slack.com");
            assert_eq!(res.xoxc, "xoxc-beta-token-987654321");
        }
        other => panic!("Expected Resolved, got {other:?}"),
    }

    srv_handle.abort();
}
