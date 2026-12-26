//! End-to-end tests for `MobileCoreRuntime` covering Stage 1 tasks 1.2–1.5.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_mobile_ffi::fingerprint::derive_mobile_machine_id;
use botseat_mobile_ffi::runtime::MobileCoreRuntime;
use botseat_mobile_ffi::types::{
    DraftPayload, MobileInitConfig, MobileSpaceKind, OutboxStatus, SendMessageRequest,
    SignInRequest,
};
use serde_json::{Value, json};

struct MockServerState {
    channel_id: String,
    received_messages: tokio::sync::Mutex<Vec<(String, String)>>,
    post_count: AtomicUsize,
}

async fn handle_login(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let username = body["username"].as_str().unwrap_or("owner");
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "token": format!("tok-{username}"),
            "user": {
                "id": format!("uid-{username}"),
                "username": username,
                "displayName": username,
            }
        })),
    )
}

async fn handle_bootstrap(State(st): State<Arc<MockServerState>>) -> Json<Value> {
    Json(json!({
        "cursor": "1",
        "workspace": { "userId": "uid-owner", "username": "owner" },
        "bots": [{ "id": "bot-1", "name": "Researcher" }],
        "channels": [{ "id": st.channel_id, "name": "Researcher", "kind": "bot_dm" }],
        "spaceContext": { "spaceKind": "personal" }
    }))
}

async fn handle_post_message(
    State(st): State<Arc<MockServerState>>,
    Path(_ch): Path<String>,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    st.post_count.fetch_add(1, Ordering::SeqCst);
    let cid = body["clientId"].as_str().unwrap_or("").to_owned();
    let content = body["content"].as_str().unwrap_or("").to_owned();
    let mut guard = st.received_messages.lock().await;
    if !guard.iter().any(|(c, _)| c == &cid) {
        guard.push((cid.clone(), content));
    }
    (
        StatusCode::ACCEPTED,
        Json(json!({
            "messageId": format!("srv-msg-{cid}"),
            "sequence": 2,
        })),
    )
}

async fn handle_get_delivery(
    State(st): State<Arc<MockServerState>>,
    Path((_ch, cid)): Path<(String, String)>,
) -> Json<Value> {
    let guard = st.received_messages.lock().await;
    if guard.iter().any(|(c, _)| c == &cid) {
        Json(json!({
            "delivered": true,
            "clientId": cid,
            "messageId": format!("srv-msg-{cid}"),
            "sequence": 2,
        }))
    } else {
        Json(json!({ "delivered": false, "clientId": cid }))
    }
}

async fn handle_sse(State(st): State<Arc<MockServerState>>) -> Response {
    let body = format!(
        "event: connected\ndata: {{\"ok\":true}}\n\nevent: message.created\ndata: {{\"sequence\":\"3\",\"topic\":\"message.created\",\"entityId\":\"srv-ev-3\",\"payload\":{{\"id\":\"srv-ev-3\",\"channelId\":\"{}\",\"content\":\"bot reply\"}}}}\n\n",
        st.channel_id
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(body))
        .unwrap()
        .into_response()
}

#[tokio::test]
async fn runtime_e2e_login_bootstrap_sse_offline_outbox_and_space_isolation() {
    let st = Arc::new(MockServerState {
        channel_id: "01950000-0000-7000-8000-000000000001".to_owned(),
        received_messages: tokio::sync::Mutex::new(Vec::new()),
        post_count: AtomicUsize::new(0),
    });
    let app = Router::new()
        .route("/api/v0/auth/login", post(handle_login))
        .route("/api/v0/client-bootstrap", get(handle_bootstrap))
        .route("/api/v0/channels/{id}/messages", post(handle_post_message))
        .route(
            "/api/v0/channels/{id}/message-deliveries/{cid}",
            get(handle_get_delivery),
        )
        .route("/api/v0/events", get(handle_sse))
        .with_state(Arc::clone(&st));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let tmp = tempfile::tempdir().unwrap();
    let rt = MobileCoreRuntime::new(MobileInitConfig {
        data_dir: tmp.path().to_string_lossy().into_owned(),
        master_key: vec![0xABu8; 32],
        platform: "android".to_owned(),
        client_version: "1.0.0".to_owned(),
        raw_hardware_id: Some("9774d56d682e549c".to_owned()),
    })
    .unwrap();

    // 1. Handshake confirms byte-exact fixed machineId vector
    let hs = rt.handshake().unwrap();
    assert_eq!(
        hs.machine_id.as_deref(),
        Some("eba99b06-b59e-5338-b49a-7ddb2b07a55b")
    );
    assert_eq!(
        derive_mobile_machine_id("ios", "A1B2C3D4-E5F6-47A8-9B0C-1234567890AB"),
        "99add0ee-38b6-5d10-b3b8-ea90cff6b9ee"
    );

    // 2. Sign in to Personal space and bootstrap
    let personal = rt
        .sign_in(SignInRequest {
            server_url: format!("http://{addr}"),
            username: "owner".to_owned(),
            password: "pw".to_owned(),
            space_kind: MobileSpaceKind::Personal,
            enterprise_id: None,
            enterprise_name: None,
        })
        .await
        .unwrap();
    let snap = rt.bootstrap_active_space().await.unwrap();
    assert_eq!(snap.cursor, 1);
    assert_eq!(snap.channels.len(), 1);

    // Save a draft in Personal space
    rt.save_draft(
        &st.channel_id,
        &DraftPayload {
            text: "personal draft text".to_owned(),
            attachments: vec![],
            reply_to_message_id: None,
            is_fork: false,
            updated_at_ms: 100,
            extra_json: None,
        },
    )
    .unwrap();

    // 3. Offline enqueue (attempt_immediate_send=false) -> stays Pending, then flush -> Reconciled once
    let queued = rt
        .send_message_optimistic(
            SendMessageRequest {
                channel_id: st.channel_id.clone(),
                content: "offline message".to_owned(),
                attachment_refs: vec![],
                reply_to_message_id: None,
                client_id: None,
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(queued.status, OutboxStatus::Pending);

    let flushed = rt.flush_outbox().await.unwrap();
    assert_eq!(flushed.len(), 1);
    assert_eq!(flushed[0].status, OutboxStatus::Reconciled);
    assert_eq!(st.received_messages.lock().await.len(), 1);

    // 4. Start SSE sync and observe incoming event seq=3
    let mut proj_rx = rt.subscribe_projections();
    rt.start_sync().unwrap();
    let mut saw_seq3 = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(delta)) =
            tokio::time::timeout(Duration::from_millis(200), proj_rx.recv()).await
            && delta.cursor >= 3
        {
            saw_seq3 = true;
            break;
        }
    }
    rt.stop_sync();
    assert!(saw_seq3, "expected SSE event seq 3");

    // 5. Sign in to Enterprise space -> personal draft isolated & enterprise model write blocked
    let enterprise = rt
        .sign_in(SignInRequest {
            server_url: format!("http://{addr}"),
            username: "emp".to_owned(),
            password: "pw".to_owned(),
            space_kind: MobileSpaceKind::Enterprise,
            enterprise_id: Some("ent-1".to_owned()),
            enterprise_name: Some("StarTech".to_owned()),
        })
        .await
        .unwrap();
    assert_ne!(personal.space_partition_key, enterprise.space_partition_key);
    assert!(rt.load_draft(&st.channel_id).unwrap().is_none());

    let locked_err = rt
        .guard_enterprise_write_path("PATCH", "/api/v0/server-settings/inference")
        .unwrap_err();
    assert_eq!(locked_err.code, "enterprise_model_managed_by_hub");

    // 6. Switch back to Personal space -> personal draft still intact
    rt.switch_saved_space(&personal.space_partition_key)
        .unwrap();
    assert_eq!(
        rt.load_draft(&st.channel_id).unwrap().unwrap().text,
        "personal draft text"
    );

    // 7. Wipe enterprise space cleanly
    rt.sign_out(&enterprise.space_partition_key, true)
        .await
        .unwrap();
    let remaining = rt.list_saved_spaces().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(
        remaining[0].space_partition_key,
        personal.space_partition_key
    );
}

struct UploadSeen {
    bot_id: String,
    content_type: String,
    body: Vec<u8>,
    authed: bool,
}

#[derive(Default)]
struct UploadCapture {
    seen: tokio::sync::Mutex<Vec<UploadSeen>>,
}

async fn handle_put_avatar(
    State(cap): State<Arc<UploadCapture>>,
    Path(bot_id): Path<String>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Json<Value> {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let authed = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("Bearer "));
    cap.seen.lock().await.push(UploadSeen {
        bot_id: bot_id.clone(),
        content_type,
        body: body.to_vec(),
        authed,
    });
    Json(json!({ "bot": { "id": bot_id, "avatarAssetSha256": "abc" } }))
}

#[tokio::test]
async fn runtime_api_upload_bytes_sends_raw_body_with_content_type_and_auth() {
    let cap = Arc::new(UploadCapture::default());
    let app = Router::new()
        .route("/api/v0/auth/login", post(handle_login))
        .route(
            "/api/v0/bots/{id}/avatar",
            axum::routing::put(handle_put_avatar),
        )
        .with_state(Arc::clone(&cap));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let tmp = tempfile::tempdir().unwrap();
    let rt = MobileCoreRuntime::new(MobileInitConfig {
        data_dir: tmp.path().to_string_lossy().into_owned(),
        master_key: vec![0xABu8; 32],
        platform: "android".to_owned(),
        client_version: "1.0.0".to_owned(),
        raw_hardware_id: Some("9774d56d682e549c".to_owned()),
    })
    .unwrap();
    rt.sign_in(SignInRequest {
        server_url: format!("http://{addr}"),
        username: "owner".to_owned(),
        password: "pw".to_owned(),
        space_kind: MobileSpaceKind::Personal,
        enterprise_id: None,
        enterprise_name: None,
    })
    .await
    .unwrap();

    let png = vec![0x89u8, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 7, 7, 7];
    let out = rt
        .api_upload_bytes("PUT", "/api/v0/bots/bot-1/avatar", "image/png", png.clone())
        .await
        .unwrap();
    let parsed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(parsed["bot"]["id"], "bot-1");

    let seen = cap.seen.lock().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].bot_id, "bot-1");
    assert_eq!(seen[0].content_type, "image/png");
    assert_eq!(seen[0].body, png);
    assert!(seen[0].authed, "upload must carry the session bearer token");
    drop(seen);

    // Empty bodies are rejected locally without hitting the server.
    let err = rt
        .api_upload_bytes("PUT", "/api/v0/bots/bot-1/avatar", "image/png", Vec::new())
        .await
        .unwrap_err();
    assert_eq!(err.code, "invalid_upload_size");
    assert_eq!(cap.seen.lock().await.len(), 1);
}
