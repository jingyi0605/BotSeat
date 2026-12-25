use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_plugins::connectors::find_builtin_manifest;
use botseat_plugins::connectors::slack::{
    SLACK_POLL_EVENTS_TOOL, SlackAccount, SlackApiClient, SlackInboundEvents,
    SlackXoxcBootstrapOutcome, bootstrap_xoxc_from_xoxd, dispatch_slack_tool,
    slack_tool_descriptors, spawn_slack_watcher, spawn_slack_watcher_with_budget,
    validate_slack_credentials,
};
use botseat_plugins::host_gate::{
    ToolInvocationContext, enforce_tool_invocation_gate, filter_bot_visible_tools,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

type SeenTeamIds = Arc<Mutex<Vec<(String, Option<String>)>>>;

#[derive(Clone)]
struct MockSlackState {
    base_ws_url: String,
    expected_xoxc: String,
    expected_xoxd: String,
    allow_rtm: Arc<AtomicBool>,
    rtm_transient_failures_left: Arc<AtomicUsize>,
    rtm_connect_calls: Arc<AtomicUsize>,
    expired: Arc<AtomicBool>,
    read_429_left: Arc<AtomicUsize>,
    write_429_always: Arc<AtomicBool>,
    posted_messages: Arc<Mutex<Vec<Value>>>,
    post_attempts: Arc<AtomicUsize>,
    reactions: Arc<Mutex<Vec<Value>>>,
    history_messages: Arc<Mutex<Vec<Value>>>,
    thread_replies: Arc<Mutex<BTreeMap<String, Vec<Value>>>>,
    history_calls: Arc<AtomicUsize>,
    total_poll_api_calls: Arc<AtomicUsize>,
    polled_channels: Arc<Mutex<Vec<String>>>,
    extra_channels_100: Arc<AtomicBool>,
    seen_team_ids: SeenTeamIds,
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
    st.rtm_connect_calls.fetch_add(1, Ordering::SeqCst);
    let transient = st.rtm_transient_failures_left.load(Ordering::SeqCst);
    if transient > 0 {
        st.rtm_transient_failures_left
            .fetch_sub(1, Ordering::SeqCst);
        return (
            StatusCode::OK,
            Json(json!({ "ok": false, "error": "internal_error" })),
        );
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
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    st.seen_team_ids
        .lock()
        .await
        .push(("conversations.list".to_owned(), q.get("team_id").cloned()));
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
                    "id": "C0999NOTJOIN",
                    "name": "unjoined",
                    "is_channel": true,
                    "is_private": false,
                    "is_im": false,
                    "is_mpim": false,
                    "is_member": false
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

async fn handle_users_conversations(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    st.total_poll_api_calls.fetch_add(1, Ordering::SeqCst);
    st.seen_team_ids
        .lock()
        .await
        .push(("users.conversations".to_owned(), q.get("team_id").cloned()));
    if st.extra_channels_100.load(Ordering::SeqCst) {
        let mut channels = Vec::with_capacity(100);
        for i in 0..100 {
            channels.push(json!({
                "id": format!("C000000{:03}", i),
                "name": format!("chan-{i}"),
                "is_channel": true,
                "is_private": false,
                "is_im": false,
                "is_mpim": false,
                "is_member": true
            }));
        }
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "channels": channels,
                "response_metadata": { "next_cursor": "" }
            })),
        );
    }
    let cursor = q.get("cursor").map(String::as_str).unwrap_or("");
    if cursor == "page2" {
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "channels": [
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
        );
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
                    "is_member": true
                }
            ],
            "response_metadata": { "next_cursor": "page2" }
        })),
    )
}

async fn handle_users_list(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    st.seen_team_ids
        .lock()
        .await
        .push(("users.list".to_owned(), q.get("team_id").cloned()));
    let cursor = q.get("cursor").map(String::as_str).unwrap_or("");
    if cursor == "users_p2" {
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "members": [
                    {
                        "id": "U0222ZARA0",
                        "name": "zara",
                        "real_name": "Zara PageTwo",
                        "profile": { "display_name": "zara.p2", "email": "zara@example.com" },
                        "is_bot": false,
                        "deleted": false
                    }
                ],
                "response_metadata": { "next_cursor": "" }
            })),
        );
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
            ],
            "response_metadata": { "next_cursor": "users_p2" }
        })),
    )
}

async fn handle_conversations_history(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e.into_response();
    }
    let left_429 = st.read_429_left.load(Ordering::SeqCst);
    if left_429 > 0 {
        st.read_429_left.fetch_sub(1, Ordering::SeqCst);
        let mut resp = (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "ok": false, "error": "ratelimited" })),
        )
            .into_response();
        resp.headers_mut()
            .insert("retry-after", HeaderValue::from_static("0"));
        return resp;
    }

    st.history_calls.fetch_add(1, Ordering::SeqCst);
    st.total_poll_api_calls.fetch_add(1, Ordering::SeqCst);
    let ch = q.get("channel").cloned().unwrap_or_default();
    st.polled_channels.lock().await.push(ch.clone());
    let oldest = q.get("oldest").cloned();
    let limit = q
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(50);
    let offset = q
        .get("cursor")
        .and_then(|v| v.strip_prefix("off_"))
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);

    let all = st.history_messages.lock().await;
    // Slack returns newest-first in conversations.history
    let mut filtered: Vec<Value> = all
        .iter()
        .filter(|m| m.get("channel").and_then(Value::as_str) == Some(ch.as_str()))
        .filter(|m| {
            let Some(ref o) = oldest else { return true };
            m.get("ts").and_then(Value::as_str).unwrap_or("") > o.as_str()
        })
        .cloned()
        .collect();
    filtered.reverse();

    let total = filtered.len();
    let end = (offset + limit).min(total);
    let page = if offset < total {
        filtered[offset..end].to_vec()
    } else {
        Vec::new()
    };
    let has_more = end < total;
    let next_cursor = if has_more {
        format!("off_{end}")
    } else {
        String::new()
    };

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "messages": page,
            "has_more": has_more,
            "response_metadata": { "next_cursor": next_cursor }
        })),
    )
        .into_response()
}

async fn handle_conversations_replies(
    State(st): State<MockSlackState>,
    headers: HeaderMap,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> impl IntoResponse {
    if let Err(e) = check_auth(&headers, &st) {
        return e;
    }
    let ts = q.get("ts").cloned().unwrap_or_default();
    let replies = st
        .thread_replies
        .lock()
        .await
        .get(&ts)
        .cloned()
        .unwrap_or_else(|| {
            vec![
                json!({ "ts": "1700000001.000100", "user": "U0111ALICE", "text": "Parent" }),
                json!({ "ts": "1700000002.000100", "thread_ts": "1700000001.000100", "user": "U0111ALICE", "text": "Reply 1" }),
            ]
        });
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "messages": replies,
            "has_more": false,
            "response_metadata": { "next_cursor": "" }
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
        return e.into_response();
    }
    st.post_attempts.fetch_add(1, Ordering::SeqCst);
    if st.write_429_always.load(Ordering::SeqCst) {
        let mut resp = (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "ok": false, "error": "ratelimited" })),
        )
            .into_response();
        resp.headers_mut()
            .insert("retry-after", HeaderValue::from_static("0"));
        return resp;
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
        .into_response()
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
    // Strictly require percent-encoded wire cookie form (`%2F`, `%2B`, `%3D`)
    if !cookie.contains("d=xoxd-bootstrap%2Fcookie%2B999%3D") {
        return (StatusCode::UNAUTHORIZED, "unauthorized".to_owned());
    }
    if q.get("domain").map(String::as_str) == Some("single.slack.com") {
        return (
            StatusCode::OK,
            r#"<!doctype html><html><script>var boot_data={"api_token":"xoxc-single-token-123456789","team_id":"T11111111","team_name":"Single Corp","team_domain":"single"};</script></html>"#.to_owned(),
        );
    }
    // Realistic HTML page from https://app.slack.com/client with embedded localConfig_v2 JSON
    (
        StatusCode::OK,
        r#"<!doctype html><html><head><title>Slack</title></head><body><script>
            var localConfig_v2 = {"teams":{
                "T11111111":{"name":"Alpha Team","domain":"alpha","token":"xoxc-alpha-token-123456789"},
                "T22222222":{"name":"Beta Team","domain":"beta","token":"xoxc-beta-token-987654321"}
            }};
        </script></body></html>"#
            .to_owned(),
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
        expected_xoxd: "xoxd-test%2Fcookie%2B987654321%3D".to_owned(),
        allow_rtm: Arc::new(AtomicBool::new(allow_rtm)),
        rtm_transient_failures_left: Arc::new(AtomicUsize::new(0)),
        rtm_connect_calls: Arc::new(AtomicUsize::new(0)),
        expired: Arc::new(AtomicBool::new(false)),
        read_429_left: Arc::new(AtomicUsize::new(0)),
        write_429_always: Arc::new(AtomicBool::new(false)),
        posted_messages: Arc::new(Mutex::new(Vec::new())),
        post_attempts: Arc::new(AtomicUsize::new(0)),
        reactions: Arc::new(Mutex::new(Vec::new())),
        history_messages: Arc::new(Mutex::new(vec![json!({
            "channel": "C0123456789",
            "ts": "1700000001.000100",
            "user": "U0111ALICE",
            "text": "Old history message",
            "reply_count": 1,
            "latest_reply": "1700000002.000100"
        })])),
        thread_replies: Arc::new(Mutex::new(BTreeMap::new())),
        history_calls: Arc::new(AtomicUsize::new(0)),
        total_poll_api_calls: Arc::new(AtomicUsize::new(0)),
        polled_channels: Arc::new(Mutex::new(Vec::new())),
        extra_channels_100: Arc::new(AtomicBool::new(false)),
        seen_team_ids: Arc::new(Mutex::new(Vec::new())),
        rtm_push_tx: Arc::new(Mutex::new(None)),
    };
    let app = Router::new()
        .route("/api/auth.test", post(handle_auth_test))
        .route("/api/rtm.connect", get(handle_rtm_connect))
        .route("/rtm", get(handle_rtm_ws))
        .route("/api/conversations.list", get(handle_conversations_list))
        .route("/api/users.conversations", get(handle_users_conversations))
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

    // Wait for RTM & watcher auth.test
    for _ in 0..30 {
        if st.rtm_push_tx.lock().await.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // 2. Identity discovery lives in connection_status; channels_me calls users.conversations!
    let status = dispatch_slack_tool(&account, "connection_status", &json!({}))
        .await
        .unwrap();
    assert_eq!(
        status["structuredContent"]["workspace"]["teamId"],
        "T01234567"
    );
    let ak = status["structuredContent"]["subscription_account_key"]
        .as_str()
        .unwrap();
    assert_eq!(ak.len(), 24);

    let me = dispatch_slack_tool(&account, "channels_me", &json!({}))
        .await
        .unwrap();
    assert_eq!(me["structuredContent"]["channels"][0]["id"], "C0123456789");
    assert_eq!(me["structuredContent"]["nextCursor"], "page2");

    let list = dispatch_slack_tool(&account, "channels_list", &json!({}))
        .await
        .unwrap();
    assert_eq!(
        list["structuredContent"]["channels"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    // users_search paginates users.list and finds page-2 user Zara!
    let users = dispatch_slack_tool(&account, "users_search", &json!({ "query": "zara" }))
        .await
        .unwrap();
    assert_eq!(users["structuredContent"]["users"][0]["id"], "U0222ZARA0");

    // Verify Enterprise Grid team_id was passed to conversations.list, users.conversations, users.list
    {
        let seen = st.seen_team_ids.lock().await;
        for endpoint in ["conversations.list", "users.conversations", "users.list"] {
            assert!(
                seen.iter()
                    .any(|(ep, tid)| ep == endpoint && tid.as_deref() == Some("T01234567")),
                "expected team_id=T01234567 on {endpoint}, saw {seen:?}"
            );
        }
    }

    // Resolve #general and @alice to channel/DM IDs
    let hist = dispatch_slack_tool(
        &account,
        "conversations_history",
        &json!({ "channel_id": "#general" }),
    )
    .await
    .unwrap();
    assert_eq!(hist["structuredContent"]["channelId"], "C0123456789");
    assert_eq!(
        hist["structuredContent"]["messages"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let dm_hist = dispatch_slack_tool(
        &account,
        "conversations_history",
        &json!({ "channel_id": "@alice" }),
    )
    .await
    .unwrap();
    assert_eq!(dm_hist["structuredContent"]["channelId"], "D0987654321");

    // Resolve `#unjoined` public channel via `conversations.list` fallback
    let unjoined_hist = dispatch_slack_tool(
        &account,
        "conversations_history",
        &json!({ "channel_id": "#unjoined" }),
    )
    .await
    .unwrap();
    assert_eq!(
        unjoined_hist["structuredContent"]["channelId"],
        "C0999NOTJOIN"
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

    // conversations_search_messages formats Slack IDs (including 8-char IDs) as in:<#C...> and from:<@U...>
    let search = dispatch_slack_tool(
        &account,
        "conversations_search_messages",
        &json!({
            "search_query": "launch",
            "filter_in_channel": "C1234567",
            "filter_users_from": "U1234567"
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        search["structuredContent"]["query"],
        "launch in:<#C1234567> from:<@U1234567>"
    );

    let sent = dispatch_slack_tool(
        &account,
        "conversations_add_message",
        &json!({ "channel_id": "#general", "payload": "Hello Slack!", "thread_ts": "1700000001.000100" }),
    )
    .await
    .unwrap();
    assert_eq!(sent["isError"], false);
    assert_eq!(st.posted_messages.lock().await.len(), 1);
    assert_eq!(st.posted_messages.lock().await[0]["channel"], "C0123456789");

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

    // 3. Push ignored ghost RTM frames (self echo, message_replied, tombstone, hidden:true)
    //    AND a real incoming DM message -> only the real message wakes slack_poll_events,
    //    and RTM updates watch-watermarks.json!
    let tx = st.rtm_push_tx.lock().await.clone().expect("RTM connected");
    for ghost in [
        json!({
            "type": "message",
            "channel": "D0987654321",
            "user": "U000SELF01",
            "text": "my own echo",
            "ts": "1700000100.000100"
        }),
        json!({
            "type": "message",
            "subtype": "message_replied",
            "hidden": true,
            "channel": "C0123456789",
            "ts": "1700000100.000200",
            "text": ""
        }),
        json!({
            "type": "message",
            "subtype": "tombstone",
            "channel": "C0123456789",
            "ts": "1700000100.000300",
            "text": ""
        }),
        json!({
            "type": "message",
            "hidden": true,
            "channel": "C0123456789",
            "user": "U0111ALICE",
            "ts": "1700000100.000400",
            "text": "hidden ghost"
        }),
    ] {
        tx.send(ghost.to_string()).unwrap();
    }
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

    // Verify RTM mode persisted watch-watermarks.json for D0987654321
    let wm_raw = std::fs::read_to_string(td.path().join("watch-watermarks.json")).unwrap();
    assert!(wm_raw.contains("1700000101.000200"));
    assert!(!wm_raw.contains("xoxc-"));
    assert!(!wm_raw.contains("xoxd-"));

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
async fn slack_read_tools_retry_429_and_compact_oversized_payload_while_writes_never_retry() {
    let (base_http, st, srv_handle) = start_mock_slack_server(false).await;
    let td = tempfile::tempdir().unwrap();
    let creds = validate_slack_credentials(&st.expected_xoxc, &st.expected_xoxd).unwrap();
    let client = SlackApiClient::new(creds, Some(format!("{base_http}/api"))).unwrap();
    let inbound = Arc::new(SlackInboundEvents::open(td.path()).unwrap());
    let watcher = spawn_slack_watcher(
        client.clone(),
        Arc::clone(&inbound),
        td.path().to_path_buf(),
        Duration::from_secs(60),
    );
    let account = SlackAccount::new(
        "01960000-0000-7000-8000-000000000110".to_owned(),
        false,
        client,
        Arc::clone(&inbound),
        watcher,
    );

    // Seed 30 oversized messages with huge `blocks` + long text (> 100 KB raw)
    {
        let mut hist = st.history_messages.lock().await;
        hist.clear();
        let big_text = "x".repeat(3_500);
        let huge_blocks = vec![
            json!({"type": "section", "text": {"type": "mrkdwn", "text": "b".repeat(4_000)}});
            3
        ];
        for i in 0..30 {
            hist.push(json!({
                "channel": "C0123456789",
                "ts": format!("17000001{:02}.000100", i),
                "user": "U0111ALICE",
                "text": big_text,
                "blocks": huge_blocks,
            }));
        }
    }

    // Read endpoint hits 429 twice (Retry-After: 0) and succeeds via bounded read retry!
    st.read_429_left.store(2, Ordering::SeqCst);
    let hist_res = dispatch_slack_tool(
        &account,
        "conversations_history",
        &json!({ "channel_id": "C0123456789", "limit": 30 }),
    )
    .await
    .unwrap();
    assert_eq!(st.read_429_left.load(Ordering::SeqCst), 0);
    assert_eq!(hist_res["isError"], false);
    assert_eq!(hist_res["structuredContent"]["truncated"], true);
    let payload_text = hist_res["content"][0]["text"].as_str().unwrap();
    assert!(
        payload_text.len() < 60_000,
        "compacted payload must stay strictly under 65k Layer-2 cap, got {} bytes",
        payload_text.len()
    );
    assert!(!payload_text.contains("\"blocks\""));

    // Write endpoint hits 429 and MUST NOT auto-retry (exact attempt count == 1)
    st.write_429_always.store(true, Ordering::SeqCst);
    let write_err = dispatch_slack_tool(
        &account,
        "conversations_add_message",
        &json!({ "channel_id": "C0123456789", "payload": "never retry write" }),
    )
    .await
    .unwrap_err();
    assert_eq!(write_err.code(), "slack_rate_limited");
    assert_eq!(st.post_attempts.load(Ordering::SeqCst), 1);

    account.close();
    srv_handle.abort();
}

#[tokio::test]
async fn slack_polling_fallback_paginates_busy_channel_fetches_thread_replies_and_retries_transient_rtm()
 {
    let (base_http, st, srv_handle) = start_mock_slack_server(false).await;
    // First 2 rtm.connect calls return transient `internal_error` -> watcher MUST retry RTM
    // instead of immediately locking into polling on a transient error; call 3 returns
    // `not_allowed_token_type` -> watcher transitions to polling cleanly.
    st.rtm_transient_failures_left.store(2, Ordering::SeqCst);

    let td = tempfile::tempdir().unwrap();
    let creds = validate_slack_credentials(&st.expected_xoxc, &st.expected_xoxd).unwrap();
    let client = SlackApiClient::new(creds, Some(format!("{base_http}/api"))).unwrap();
    let inbound = Arc::new(SlackInboundEvents::open(td.path()).unwrap());
    let watcher = spawn_slack_watcher(
        client.clone(),
        Arc::clone(&inbound),
        td.path().to_path_buf(),
        Duration::from_millis(80),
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

    // Wait for transient RTM retries (3 calls total) + cold watermark seeding pass
    for _ in 0..60 {
        if st.rtm_connect_calls.load(Ordering::SeqCst) >= 3
            && st.history_calls.load(Ordering::SeqCst) >= 2
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        st.rtm_connect_calls.load(Ordering::SeqCst) >= 3,
        "transient RTM errors must retry with backoff before permanent polling switch"
    );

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

    // Push 60 new messages (>50 single-page limit) to C0123456789 AND a new thread reply to the
    // seeded thread `1700000001.000100`!
    {
        let mut hist = st.history_messages.lock().await;
        for i in 1..=60 {
            hist.push(json!({
                "channel": "C0123456789",
                "ts": format!("17000005{:02}.000100", i),
                "user": "U0111ALICE",
                "text": format!("Busy msg #{i}")
            }));
        }
    }
    {
        let mut replies = st.thread_replies.lock().await;
        replies.insert(
            "1700000001.000100".to_owned(),
            vec![
                json!({ "ts": "1700000001.000100", "user": "U0111ALICE", "text": "Parent" }),
                json!({ "ts": "1700000002.000100", "thread_ts": "1700000001.000100", "user": "U0111ALICE", "text": "Seeded old reply" }),
                json!({ "ts": "1700000900.000100", "thread_ts": "1700000001.000100", "user": "U0111ALICE", "text": "Brand new thread reply!" }),
            ],
        );
    }

    // Drain all events across batches (max 50/poll) -> must receive ALL 60 channel messages + 1 new thread reply = 61!
    let mut received: Vec<Value> = Vec::new();
    let mut cursor: Option<u64> = None;
    for _ in 0..10 {
        let batch = dispatch_slack_tool(
            &account,
            SLACK_POLL_EVENTS_TOOL,
            &json!({ "cursor": cursor, "waitSeconds": 2 }),
        )
        .await
        .unwrap();
        let evs = batch["structuredContent"]["events"].as_array().unwrap();
        cursor = batch["structuredContent"]["cursor"].as_u64();
        received.extend(evs.iter().cloned());
        if received.len() >= 61 {
            break;
        }
    }
    assert_eq!(
        received.len(),
        61,
        "must receive all 60 paginated busy-channel messages + 1 thread reply"
    );
    assert!(received.iter().any(|e| e["text"] == "Busy msg #1"));
    assert!(received.iter().any(|e| e["text"] == "Busy msg #60"));
    assert!(
        received
            .iter()
            .any(|e| e["text"] == "Brand new thread reply!")
    );

    let wm_raw = std::fs::read_to_string(td.path().join("watch-watermarks.json")).unwrap();
    assert!(!wm_raw.contains("xoxc-"));
    assert!(!wm_raw.contains("xoxd-"));

    account.close();
    srv_handle.abort();
}

#[tokio::test]
async fn slack_bootstrap_xoxc_from_xoxd_supports_html_multi_workspace_and_preserves_encoded_d_cookie()
 {
    let (base_http, _st, srv_handle) = start_mock_slack_server(false).await;

    // Multi-workspace HTML page returns SelectWorkspace { workspaces, candidates } with encoded wire cookie
    let multi = bootstrap_xoxc_from_xoxd(
        "xoxd-bootstrap%2Fcookie%2B999%3D",
        None,
        &[],
        Some(&base_http),
    )
    .await
    .unwrap();
    match multi {
        SlackXoxcBootstrapOutcome::SelectWorkspace {
            workspaces,
            candidates,
        } => {
            assert_eq!(workspaces.len(), 2);
            assert_eq!(candidates.len(), 2);
            let json_str = serde_json::to_string(&workspaces).unwrap();
            assert!(!json_str.contains("xoxc-"));
            assert!(!json_str.contains("xoxd-"));
        }
        other => panic!("Expected SelectWorkspace, got {other:?}"),
    }

    // Raw unencoded cookie input is percent-encoded on the wire and resolves beta.slack.com
    let resolved = bootstrap_xoxc_from_xoxd(
        "xoxd-bootstrap/cookie+999=",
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
            assert_eq!(res.xoxc.as_str(), "xoxc-beta-token-987654321");
        }
        other => panic!("Expected Resolved, got {other:?}"),
    }

    srv_handle.abort();
}

#[tokio::test]
async fn slack_priority_channel_polled_every_tick_under_100_channels_and_global_budget_bounded() {
    let (base_http, st, srv_handle) = start_mock_slack_server(false).await;
    st.extra_channels_100.store(true, Ordering::SeqCst);
    {
        let mut hist = st.history_messages.lock().await;
        hist.clear();
        hist.push(json!({
            "channel": "C000000099",
            "ts": "1700000001.000100",
            "user": "U0111ALICE",
            "text": "old incident"
        }));
    }

    let td = tempfile::tempdir().unwrap();
    let creds = validate_slack_credentials(&st.expected_xoxc, &st.expected_xoxd).unwrap();
    let client = SlackApiClient::new(creds, Some(format!("{base_http}/api"))).unwrap();
    let inbound = Arc::new(SlackInboundEvents::open(td.path()).unwrap());
    let watcher = spawn_slack_watcher_with_budget(
        client.clone(),
        Arc::clone(&inbound),
        td.path().to_path_buf(),
        Duration::from_millis(60),
        0,
    );
    // Register quiet channel C000000099 as routine-watched priority channel via slack_poll_events
    let account = SlackAccount::new(
        "01960000-0000-7000-8000-000000000115".to_owned(),
        false,
        client.clone(),
        Arc::clone(&inbound),
        watcher,
    );
    let _ = dispatch_slack_tool(
        &account,
        SLACK_POLL_EVENTS_TOOL,
        &json!({ "waitSeconds": 0, "priorityChannels": ["C000000099"] }),
    )
    .await
    .unwrap();

    // Wait for several ticks across 100 channels
    for _ in 0..40 {
        if st.history_calls.load(Ordering::SeqCst) >= 24 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    // Priority channel C000000099 must have been polled multiple times (every tick!) even among 100 channels
    let p99_count = st
        .polled_channels
        .lock()
        .await
        .iter()
        .filter(|c| c.as_str() == "C000000099")
        .count();
    assert!(
        p99_count >= 3,
        "priority channel C000000099 must be polled on every tick among 100 channels, got {p99_count}"
    );

    // Push a fresh alert on C000000099 -> must wake immediately
    st.history_messages.lock().await.push(json!({
        "channel": "C000000099",
        "ts": "1700000999.000100",
        "user": "U0111ALICE",
        "text": "SEV1 outage in #incidents"
    }));
    let wake = dispatch_slack_tool(
        &account,
        SLACK_POLL_EVENTS_TOOL,
        &json!({ "waitSeconds": 2, "priorityChannels": ["C000000099"] }),
    )
    .await
    .unwrap();
    let evs = wake["structuredContent"]["events"].as_array().unwrap();
    assert!(evs.iter().any(|e| e["resourceId"] == "C000000099"));
    account.close();

    // Now verify the global 40 req/min token-bucket pacer bounds API traffic under 100 channels!
    let td2 = tempfile::tempdir().unwrap();
    st.total_poll_api_calls.store(0, Ordering::SeqCst);
    let inbound2 = Arc::new(SlackInboundEvents::open(td2.path()).unwrap());
    let watcher2 = spawn_slack_watcher_with_budget(
        client,
        Arc::clone(&inbound2),
        td2.path().to_path_buf(),
        Duration::from_millis(50),
        40,
    );
    tokio::time::sleep(Duration::from_millis(1800)).await;
    watcher2.stop();
    let total_calls = st.total_poll_api_calls.load(Ordering::SeqCst);
    assert!(
        total_calls <= 10,
        "global 40 req/min pacer must bound total API calls over 1.8s (burst 6 + <=2 refill), got {total_calls}"
    );

    srv_handle.abort();
}
