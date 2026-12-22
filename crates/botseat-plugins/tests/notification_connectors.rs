//! Stage 5.3 tests: All 11 one-way outbound notification channels sharing `notify_shared.rs`.

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use botseat_plugins::connectors::{
    ALL_NOTIFICATION_PLUGIN_KEYS, NotificationChannelKind, NotificationChannelRequest,
    deliver_outbound_notification,
};
use botseat_plugins::notifications::{NotificationCategory, PluginNotificationDeliveryInput};
use chrono::Utc;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use uuid::Uuid;

type CapturedLog = Arc<Mutex<Vec<(String, Value)>>>;

async fn spawn_notify_mock() -> (String, CapturedLog) {
    let log: CapturedLog = Arc::new(Mutex::new(Vec::new()));
    let st = Arc::clone(&log);

    let app = Router::new()
        .route(
            "/ok/{channel}",
            post(
                |State(log): State<CapturedLog>,
                 axum::extract::Path(ch): axum::extract::Path<String>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let priority_hdr = headers
                        .get("x-priority")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    log.lock()
                        .unwrap()
                        .push((ch, json!({"body": body, "xPriority": priority_hdr})));
                    Json(json!({"code": 0, "errcode": 0, "ok": true}))
                },
            ),
        )
        .route(
            "/rate-limit",
            post(|| async {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("retry-after", "42")],
                    "too many requests with secret-tok-999",
                )
                    .into_response()
            }),
        )
        .route(
            "/bad-sign",
            post(|| async {
                Json(json!({"errcode": 310000, "errmsg": "invalid sign secret-sign-888"}))
            }),
        )
        .with_state(st);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), log)
}

#[tokio::test]
async fn all_11_notification_channels_deliver_boost_action_handle_429_and_redact_secrets() {
    assert_eq!(ALL_NOTIFICATION_PLUGIN_KEYS.len(), 11);
    let (base, log) = spawn_notify_mock().await;

    for &key in ALL_NOTIFICATION_PLUGIN_KEYS {
        let kind = NotificationChannelKind::from_plugin_key(key).unwrap();
        let req = NotificationChannelRequest {
            kind,
            endpoint_url: format!("{base}/ok/{key}"),
            secret_token: Some("tok-secret-123".into()),
            signing_secret: Some("sign-secret-456".into()),
            target_id: Some("chat-001".into()),
            proxy_url: None,
            input: PluginNotificationDeliveryInput {
                delivery_id: Uuid::new_v4(),
                category: NotificationCategory::Action,
                title: "Action Required".into(),
                body: "A".repeat(2500),
                occurred_at: Utc::now(),
            },
        };
        let out = deliver_outbound_notification(&req).await.unwrap();
        assert!(out.sent, "channel {key} should have delivered");
    }

    // Verify action priority boost on Bark, Gotify, Ntfy, and 2,000-char cap on Discord
    let captured = log.lock().unwrap().clone();
    assert_eq!(captured.len(), 11);
    let bark = captured.iter().find(|(k, _)| k == "bark-notify").unwrap();
    assert_eq!(bark.1["body"]["level"], "timeSensitive");
    let gotify = captured.iter().find(|(k, _)| k == "gotify-notify").unwrap();
    assert_eq!(gotify.1["body"]["priority"], 8);
    let ntfy = captured.iter().find(|(k, _)| k == "ntfy-notify").unwrap();
    assert_eq!(ntfy.1["xPriority"], "4");
    let discord = captured
        .iter()
        .find(|(k, _)| k == "discord-notify")
        .unwrap();
    assert!(
        discord.1["body"]["content"]
            .as_str()
            .unwrap()
            .chars()
            .count()
            <= 2000
    );
    let feishu = captured.iter().find(|(k, _)| k == "feishu-notify").unwrap();
    assert!(
        feishu.1["body"]["sign"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    // 429 rate-limit -> retryable=true, retry_after_seconds=42, secret redacted
    let rl_req = NotificationChannelRequest {
        kind: NotificationChannelKind::Bark,
        endpoint_url: format!("{base}/rate-limit"),
        secret_token: Some("secret-tok-999".into()),
        signing_secret: None,
        target_id: None,
        proxy_url: None,
        input: PluginNotificationDeliveryInput {
            delivery_id: Uuid::new_v4(),
            category: NotificationCategory::Result,
            title: "Done".into(),
            body: "Finished".into(),
            occurred_at: Utc::now(),
        },
    };
    let rl_out = deliver_outbound_notification(&rl_req).await.unwrap();
    assert!(!rl_out.sent);
    assert!(rl_out.retryable);
    assert_eq!(rl_out.retry_after_seconds, Some(42));
    assert!(!rl_out.error.as_deref().unwrap().contains("secret-tok-999"));

    // Invalid DingTalk signature -> retryable=false, secret redacted
    let bad_sign_req = NotificationChannelRequest {
        kind: NotificationChannelKind::DingTalk,
        endpoint_url: format!("{base}/bad-sign"),
        secret_token: None,
        signing_secret: Some("secret-sign-888".into()),
        target_id: None,
        proxy_url: None,
        input: PluginNotificationDeliveryInput {
            delivery_id: Uuid::new_v4(),
            category: NotificationCategory::Todo,
            title: "Todo".into(),
            body: "Check".into(),
            occurred_at: Utc::now(),
        },
    };
    let bad_out = deliver_outbound_notification(&bad_sign_req).await.unwrap();
    assert!(!bad_out.sent);
    assert!(!bad_out.retryable);
    assert!(
        !bad_out
            .error
            .as_deref()
            .unwrap()
            .contains("secret-sign-888")
    );

    // Public plaintext HTTP rejected
    let pub_http = NotificationChannelRequest {
        kind: NotificationChannelKind::Gotify,
        endpoint_url: "http://gotify.public-domain.example/message".into(),
        secret_token: Some("tok".into()),
        signing_secret: None,
        target_id: None,
        proxy_url: None,
        input: bad_sign_req.input,
    };
    assert_eq!(
        deliver_outbound_notification(&pub_http)
            .await
            .unwrap_err()
            .code(),
        "https_required"
    );
}
