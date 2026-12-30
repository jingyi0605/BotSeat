//! Stage 5.1 tests: Communication connectors (#1 WeChat iLink, #2 Feishu, #3 DingTalk, #4 Email)
//! verified against real local Axum mock simulators.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::{Json, Router};
use botseat_plugins::connectors::comm::{
    DingTalkClient, EmailConnectorClient, EmailDraftPayload, FeishuClient, WECHAT_MAX_CHUNK_CHARS,
    WechatDiskQueue, WechatIlinkClient, WechatRateLimiter, wechat_aes128_ecb_decrypt,
    wechat_aes128_ecb_encrypt, wechat_split_chunks,
};
use botseat_plugins::manifest::{RuntimeAssetPin, sha256_hex_bytes};
use serde_json::{Value, json};
use tokio::net::TcpListener;

async fn spawn_mock_server(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn wechat_ilink_crypto_queue_rate_limit_chunking_and_simulator_e2e() {
    // 1. AES-128-ECB media roundtrip
    let key = *b"0123456789abcdef";
    let plain = b"WeChat iLink CDN encrypted image payload bytes!";
    let enc = wechat_aes128_ecb_encrypt(&key, plain);
    assert_ne!(enc.as_slice(), plain);
    assert_eq!(wechat_aes128_ecb_decrypt(&key, &enc).unwrap(), plain);
    assert!(wechat_aes128_ecb_decrypt(&key, b"short").is_err());

    // 2. 1,800 char chunking
    let long_text = "测".repeat(WECHAT_MAX_CHUNK_CHARS * 2 + 123);
    let chunks = wechat_split_chunks(&long_text);
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks[0].chars().count(), WECHAT_MAX_CHUNK_CHARS);
    assert_eq!(chunks[2].chars().count(), 123);

    // 3. Disk queue backpressure
    let mut q = WechatDiskQueue::new(2, 16);
    q.push("m1".into(), vec![1; 8]).unwrap();
    q.push("m2".into(), vec![2; 8]).unwrap();
    assert_eq!(
        q.push("m3".into(), vec![3; 1]).unwrap_err().code(),
        "wechat_queue_backpressure"
    );
    assert_eq!(q.pop().unwrap().0, "m1");

    // 4. 60s / 20 rate limiter
    let mut rl = WechatRateLimiter::default();
    let t0 = Instant::now();
    for _ in 0..20 {
        rl.check_and_record(t0).unwrap();
    }
    assert_eq!(
        rl.check_and_record(t0).unwrap_err().code(),
        "wechat_rate_limited"
    );

    // 5. Strict production domain guard
    assert!(WechatIlinkClient::production("https://evil.example.com", None).is_err());
    assert!(WechatIlinkClient::production("https://ilinkai.weixin.qq.com", None).is_ok());

    // 6. Local iLink Simulator E2E (real `/ilink/bot/*` endpoints, required iLink headers,
    //    QR start -> QR status -> send chunked with context_token -> poll msgs -> -14 session expiry)
    let sent_count = Arc::new(AtomicUsize::new(0));
    let sc = Arc::clone(&sent_count);
    let poll_step = Arc::new(AtomicUsize::new(0));
    let ps = Arc::clone(&poll_step);
    let app = Router::new()
        .route(
            "/ilink/bot/get_bot_qrcode",
            get(|headers: HeaderMap| async move {
                assert_eq!(
                    headers
                        .get("AuthorizationType")
                        .and_then(|v| v.to_str().ok()),
                    Some("ilink_bot_token")
                );
                assert!(headers.get("X-WECHAT-UIN").is_some());
                assert_eq!(
                    headers.get("iLink-App-Id").and_then(|v| v.to_str().ok()),
                    Some("bot")
                );
                assert_eq!(
                    headers
                        .get("iLink-App-ClientVersion")
                        .and_then(|v| v.to_str().ok()),
                    Some("65536")
                );
                Json(json!({
                    "ret": 0,
                    "qrcode": "wx-sess-1",
                    "qrcode_img_content": "https://weixin.qq.com/x/qr-wx-sess-1"
                }))
            }),
        )
        .route(
            "/ilink/bot/get_qrcode_status",
            get(|| async {
                Json(json!({
                    "ret": 0,
                    "status": "confirmed",
                    "bot_token": "wx-bot-token-new",
                    "baseurl": "https://ilinkai.weixin.qq.com",
                    "ilink_bot_id": "bot-123",
                    "ilink_user_id": "user-456"
                }))
            }),
        )
        .route(
            "/ilink/bot/sendmessage",
            post(
                move |State(c): State<Arc<AtomicUsize>>,
                      headers: HeaderMap,
                      Json(b): Json<Value>| async move {
                    assert_eq!(
                        headers.get("Authorization").and_then(|v| v.to_str().ok()),
                        Some("Bearer bot-tok")
                    );
                    assert_eq!(b["msg"]["to_user_id"], "peer-1");
                    assert_eq!(b["msg"]["context_token"], "ctx-tok-1");
                    assert_eq!(b["msg"]["message_type"], 2);
                    assert_eq!(b["msg"]["message_state"], 2);
                    assert_eq!(b["base_info"]["channel_version"], "1.0.0");
                    let n = c.fetch_add(1, Ordering::SeqCst) + 1;
                    Json(json!({"ret": 0, "message_id": format!("wx-msg-{n}")}))
                },
            )
            .with_state(sc),
        )
        .route(
            "/ilink/bot/getupdates",
            post(
                move |State(step): State<Arc<AtomicUsize>>,
                      headers: HeaderMap,
                      Json(b): Json<Value>| async move {
                    assert_eq!(
                        headers
                            .get("AuthorizationType")
                            .and_then(|v| v.to_str().ok()),
                        Some("ilink_bot_token")
                    );
                    assert_eq!(b["base_info"]["channel_version"], "1.0.0");
                    let n = step.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        Json(json!({
                            "ret": 0,
                            "get_updates_buf": "buf-next-1",
                            "msgs": [{
                                "message_id": 9001,
                                "from_user_id": "user-456",
                                "to_user_id": "bot-123",
                                "create_time_ms": 1798600000000_i64,
                                "context_token": "ctx-tok-9001",
                                "item_list": [{ "type": 1, "text_item": { "text": "你好微信" } }]
                            }]
                        }))
                    } else {
                        Json(json!({"ret": 0, "errcode": -14, "errmsg": "session expired"}))
                    }
                },
            )
            .with_state(ps),
        );
    let base = spawn_mock_server(app).await;
    let client = WechatIlinkClient::for_simulator(base, Some("bot-tok".into())).unwrap();
    let qr = client.start_qr_link().await.unwrap();
    assert_eq!(qr["sessionId"], "wx-sess-1");
    assert_eq!(qr["qrcodeContent"], "https://weixin.qq.com/x/qr-wx-sess-1");

    let qr_status = client.qr_link_status_for(Some("wx-sess-1")).await.unwrap();
    assert_eq!(qr_status["status"], "confirmed");
    assert_eq!(qr_status["botToken"], "wx-bot-token-new");

    let ids = client
        .send_text_chunks_with_context("peer-1", &long_text, Some("ctx-tok-1"))
        .await
        .unwrap();
    assert_eq!(ids.len(), 3);
    assert_eq!(sent_count.load(Ordering::SeqCst), 3);

    let batch = client
        .poll_updates_with_owner(None, Some("user-456"))
        .await
        .unwrap();
    assert_eq!(batch["nextCursor"], "buf-next-1");
    assert_eq!(batch["contextTokens"]["user-456"], "ctx-tok-9001");
    assert_eq!(batch["messages"][0]["providerMessageId"], "9001");
    assert_eq!(batch["messages"][0]["text"], "你好微信");
    assert_eq!(batch["messages"][0]["sender"]["isAccountOwner"], true);

    let err = client.poll_updates(Some("buf-next-1")).await.unwrap_err();
    assert_eq!(err.code(), "wechat_session_expired");
}

#[tokio::test]
async fn wechat_ilink_edge_cases_timeout_echo_owner_and_ssrf_guard() {
    use botseat_plugins::connectors::dispatcher::dispatch_builtin_connector_tool;
    use std::time::Duration;

    let stop_hits = Arc::new(AtomicUsize::new(0));
    let sh = Arc::clone(&stop_hits);
    let poll_step = Arc::new(AtomicUsize::new(0));
    let ps = Arc::clone(&poll_step);
    let qr_status_step = Arc::new(AtomicUsize::new(0));
    let qs = Arc::clone(&qr_status_step);

    let app = Router::new()
        .route(
            "/ilink/bot/get_bot_qrcode",
            get(|headers: HeaderMap| async move {
                assert!(
                    headers.get("Authorization").is_none(),
                    "QR start endpoint must not send Authorization header"
                );
                Json(json!({
                    "ret": 0,
                    "qrcode": "qr-no-auth",
                    "qrcode_img_content": "https://weixin.qq.com/x/qr-no-auth"
                }))
            }),
        )
        .route(
            "/ilink/bot/get_qrcode_status",
            get(
                move |State(step): State<Arc<AtomicUsize>>, headers: HeaderMap| async move {
                    assert!(
                        headers.get("Authorization").is_none(),
                        "QR status endpoint must not send Authorization header"
                    );
                    let n = step.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        tokio::time::sleep(Duration::from_millis(350)).await;
                    }
                    Json(json!({ "ret": 0, "status": "wait" }))
                },
            )
            .with_state(qs),
        )
        .route(
            "/ilink/bot/getupdates",
            post(
                move |State(step): State<Arc<AtomicUsize>>, headers: HeaderMap| async move {
                    assert_eq!(
                        headers.get("Authorization").and_then(|v| v.to_str().ok()),
                        Some("Bearer bot-tok-edge")
                    );
                    let n = step.fetch_add(1, Ordering::SeqCst);
                    match n {
                        0 => {
                            // Echo (message_type=2), empty item_list, group msg, non-owner DM, owner DM
                            Json(json!({
                                "ret": 0,
                                "get_updates_buf": "buf-edge-1",
                                "msgs": [
                                    {
                                        "message_id": 1001,
                                        "from_user_id": "owner-1",
                                        "message_type": 2,
                                        "context_token": "ctx-echo",
                                        "item_list": [{ "type": 1, "text_item": { "text": "bot echo" } }]
                                    },
                                    {
                                        "message_id": 1002,
                                        "from_user_id": "owner-1",
                                        "message_type": 1,
                                        "context_token": "ctx-empty",
                                        "item_list": []
                                    },
                                    {
                                        "message_id": 1003,
                                        "from_user_id": "owner-1",
                                        "group_id": "grp-9",
                                        "message_type": 1,
                                        "context_token": "ctx-group",
                                        "item_list": [{ "type": 1, "text_item": { "text": "group hi" } }]
                                    },
                                    {
                                        "message_id": 1004,
                                        "from_user_id": "stranger-2",
                                        "message_type": 1,
                                        "context_token": "ctx-stranger",
                                        "item_list": [{ "type": 1, "text_item": { "text": "stranger hi" } }]
                                    },
                                    {
                                        "message_id": 1005,
                                        "from_user_id": "owner-1",
                                        "message_type": 1,
                                        "context_token": "ctx-owner-dm",
                                        "item_list": [{ "type": 1, "text_item": { "text": "owner hi" } }]
                                    }
                                ]
                            }))
                        }
                        1 => {
                            // Simulate Tencent returning ret=-1 alongside errcode=-14
                            Json(json!({ "ret": -1, "errcode": -14, "errmsg": "expired" }))
                        }
                        _ => {
                            tokio::time::sleep(Duration::from_millis(350)).await;
                            Json(json!({ "ret": 0, "msgs": [] }))
                        }
                    }
                },
            )
            .with_state(ps),
        )
        .route(
            "/ilink/bot/sendmessage",
            post(|Json(body): Json<Value>| async move {
                assert!(
                    body["msg"].get("context_token").is_none(),
                    "context_token must be omitted when empty/None"
                );
                Json(json!({ "ret": 0, "message_id": 778899 }))
            }),
        )
        .route(
            "/ilink/bot/msg/notifystop",
            post(
                move |State(c): State<Arc<AtomicUsize>>, headers: HeaderMap| async move {
                    assert_eq!(
                        headers.get("Authorization").and_then(|v| v.to_str().ok()),
                        Some("Bearer bot-tok-edge")
                    );
                    c.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "ret": 0 }))
                },
            )
            .with_state(sh),
        );

    let base = spawn_mock_server(app).await;
    let client = WechatIlinkClient::for_simulator(&base, Some("bot-tok-edge".into()))
        .unwrap()
        .with_poll_timeout(Duration::from_millis(120));

    // QR endpoints do not leak Authorization header; timeout returns status=wait
    let qr = client.start_qr_link().await.unwrap();
    assert_eq!(qr["qrcode"], "qr-no-auth");
    let qr_timeout = client.qr_link_status_for(Some("qr-no-auth")).await.unwrap();
    assert_eq!(qr_timeout["status"], "wait");
    assert_eq!(qr_timeout["linked"], false);

    // Filtering + fail-closed owner check + contextTokens restricted to owner direct messages
    let batch = client
        .poll_updates_with_owner(None, Some("owner-1"))
        .await
        .unwrap();
    let msgs = batch["messages"].as_array().unwrap();
    assert_eq!(
        msgs.len(),
        3,
        "echo and empty-item messages must be filtered"
    );
    assert_eq!(msgs[0]["providerMessageId"], "1003");
    assert_eq!(msgs[0]["peer"]["type"], "group");
    assert_eq!(msgs[1]["providerMessageId"], "1004");
    assert_eq!(msgs[1]["sender"]["isAccountOwner"], false);
    assert_eq!(msgs[2]["providerMessageId"], "1005");
    assert_eq!(msgs[2]["sender"]["isAccountOwner"], true);
    assert_eq!(batch["contextTokens"], json!({ "owner-1": "ctx-owner-dm" }));

    // ret=-1 with errcode=-14 must still classify as wechat_session_expired
    let exp_err = client
        .poll_updates_with_owner(Some("buf-edge-1"), Some("owner-1"))
        .await
        .unwrap_err();
    assert_eq!(exp_err.code(), "wechat_session_expired");

    // getupdates long-poll timeout returns empty batch with timedOut=true and preserves cursor
    let timeout_batch = client
        .poll_updates_with_owner(Some("buf-keep"), None)
        .await
        .unwrap();
    assert_eq!(timeout_batch["timedOut"], true);
    assert_eq!(timeout_batch["nextCursor"], "buf-keep");
    assert_eq!(timeout_batch["messages"], json!([]));

    // send without context_token omits key and accepts numeric message_id
    let sent_ids = client
        .send_text_chunks_with_context("owner-1", "hello", None)
        .await
        .unwrap();
    assert_eq!(sent_ids, vec!["778899".to_owned()]);

    // remove_account notifies /ilink/bot/msg/notifystop with auth
    let removed = client.remove_account().await.unwrap();
    assert_eq!(removed["removed"], true);
    assert_eq!(stop_hits.load(Ordering::SeqCst), 1);

    // Dispatcher rejects SSRF lookalike base URL and empty peerId
    let ssrf_err = dispatch_builtin_connector_tool(
        "wechat",
        "deliver_message",
        &json!({ "peerId": "owner-1", "text": "hi" }),
        &json!({ "WECHAT_ILINK_BASE_URL": "http://localhost.evil.com" }),
        &json!({ "WECHAT_BOT_TOKEN": "tok" }),
    )
    .await
    .unwrap_err();
    assert_eq!(ssrf_err.code(), "wechat_domain_not_allowed");

    let empty_peer_err = dispatch_builtin_connector_tool(
        "wechat",
        "deliver_message",
        &json!({ "peerId": "   ", "text": "hi" }),
        &json!({ "WECHAT_ILINK_BASE_URL": base }),
        &json!({ "WECHAT_BOT_TOKEN": "tok" }),
    )
    .await
    .unwrap_err();
    assert_eq!(empty_peer_err.code(), "invalid_args");
}

#[tokio::test]
async fn feishu_dingtalk_and_email_connectors_e2e() {
    // Mock server for Feishu, DingTalk, and SMTP gateway
    let app = Router::new()
        .route(
            "/open-apis/im/v1/messages",
            post(|Json(_b): Json<Value>| async {
                Json(json!({"code": 0, "data": {"message_id": "om_123"}}))
            }),
        )
        .route(
            "/v1.0/robot/oToMessages/batchSend",
            post(|Json(_b): Json<Value>| async { Json(json!({"processQueryKey": "dt_456"})) }),
        )
        .route(
            "/smtp/send",
            post(|Json(b): Json<Value>| async move {
                Json(json!({"messageId": format!("mail-{}", b["callId"].as_str().unwrap_or("x"))}))
            }),
        );
    let base = spawn_mock_server(app).await;

    // Feishu pairing + send
    assert!(FeishuClient::verify_owner_pairing_code(
        "PAIR-9981",
        "PAIR-9981"
    ));
    assert!(!FeishuClient::verify_owner_pairing_code(
        "PAIR-9981",
        "WRONG"
    ));
    let feishu = FeishuClient::new(&base, "cli_app", "feishu-secret-val").unwrap();
    assert_eq!(
        feishu.send_direct_message("ou_1", "hi").await.unwrap(),
        "om_123"
    );

    // DingTalk stream send + dws SHA-256 pin verification
    let dt = DingTalkClient::new(&base, "dt_client", "dt-secret-val").unwrap();
    assert_eq!(
        dt.send_stream_reply("conv_1", "hello").await.unwrap(),
        "dt_456"
    );
    let dws_bytes = b"dws-binary-archive-payload";
    let good_pin = RuntimeAssetPin {
        name: "dws".into(),
        version: "0.4.2".into(),
        url: "https://releases.botseat.dev/dws.tar.gz".into(),
        sha256: sha256_hex_bytes(dws_bytes),
        max_bytes: 1024,
        optional: false,
        sources: std::collections::BTreeMap::new(),
    };
    assert!(DingTalkClient::verify_dws_binary(&good_pin, dws_bytes).is_ok());
    assert_eq!(
        DingTalkClient::verify_dws_binary(&good_pin, b"tampered")
            .unwrap_err()
            .code(),
        "sha256_mismatch"
    );

    // Email DMARC owner check, draft verify/send, and create_draft reminder
    let email = EmailConnectorClient::new(
        "owner@example.com",
        vec!["alias@example.com".into()],
        Some(format!("{base}/smtp/send")),
    )
    .unwrap();
    assert!(email.is_verified_owner_email("owner@example.com", true));
    assert!(!email.is_verified_owner_email("owner@example.com", false));
    assert!(!email.is_verified_owner_email("spoof@evil.com", true));

    let bad_draft = EmailDraftPayload {
        from: "unauthorized@evil.com".into(),
        to: vec!["client@example.com".into()],
        subject: "Hi".into(),
        body: "Body".into(),
        ..Default::default()
    };
    assert_eq!(
        email.verify_draft_route(&bad_draft).unwrap_err().code(),
        "draft_route_unverified"
    );

    let good_draft = EmailDraftPayload {
        from: "owner@example.com".into(),
        to: vec!["client@example.com".into()],
        subject: "Report".into(),
        body: "Ready".into(),
        ..Default::default()
    };
    let sent = email
        .send_reviewed_email("call-mail-1", &good_draft)
        .await
        .unwrap();
    assert_eq!(sent.get("messageId").unwrap(), "mail-call-mail-1");

    let reminded = EmailConnectorClient::maybe_append_draft_reminder("create_draft", "Draft saved");
    assert!(reminded.contains("<system_reminder>"));
    assert!(
        !EmailConnectorClient::maybe_append_draft_reminder("search_mail", "ok")
            .contains("<system_reminder>")
    );
}
