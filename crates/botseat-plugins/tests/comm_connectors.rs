//! Stage 5.1 tests: Communication connectors (#1 WeChat iLink, #2 Feishu, #3 DingTalk, #4 Email)
//! verified against real local Axum mock simulators.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use axum::extract::State;
use axum::routing::post;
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

    // 6. Local iLink Simulator E2E (QR start -> send chunked -> poll -14 session expiry)
    let sent_count = Arc::new(AtomicUsize::new(0));
    let sc = Arc::clone(&sent_count);
    let app = Router::new()
        .route(
            "/ilink/qr/start",
            post(|| async {
                Json(json!({"sessionId": "wx-sess-1", "qr": "data:image/png;base64,AA=="}))
            }),
        )
        .route(
            "/ilink/sendmessage",
            post(
                move |State(c): State<Arc<AtomicUsize>>, Json(_b): Json<Value>| async move {
                    let n = c.fetch_add(1, Ordering::SeqCst) + 1;
                    Json(json!({"messageId": format!("wx-msg-{n}")}))
                },
            )
            .with_state(sc),
        )
        .route(
            "/ilink/getupdates",
            post(|| async { Json(json!({"errcode": -14, "errmsg": "session expired"})) }),
        );
    let base = spawn_mock_server(app).await;
    let client = WechatIlinkClient::for_simulator(base, Some("bot-tok".into())).unwrap();
    let qr = client.start_qr_link().await.unwrap();
    assert_eq!(qr["sessionId"], "wx-sess-1");

    let ids = client.send_text_chunks("peer-1", &long_text).await.unwrap();
    assert_eq!(ids.len(), 3);
    assert_eq!(sent_count.load(Ordering::SeqCst), 3);

    let err = client.poll_updates(None).await.unwrap_err();
    assert_eq!(err.code(), "wechat_session_expired");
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
