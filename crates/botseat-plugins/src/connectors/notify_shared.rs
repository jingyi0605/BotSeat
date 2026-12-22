//! Shared one-way outbound notification delivery layer for all 11 notification channels:
//! `bark-notify`, `gotify-notify`, `ntfy-notify`, `pushplus-notify`, `serverchan-notify`,
//! `smtp-notify`, `telegram-notify`, `discord-notify`, `wecom-notify`, `feishu-notify`, `dingtalk-notify`.

use std::time::Duration;

use base64::Engine as _;
use botseat_core::CoreError;
use chrono::Utc;
use ring::hmac;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::notifications::{
    NotificationCategory, PluginNotificationDeliveryInput, PluginNotificationDeliveryOutcome,
    render_plain_notification,
};
use crate::redactor::redact_text;
use crate::url_guard::validate_self_hosted_endpoint;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationChannelKind {
    Bark,
    Gotify,
    Ntfy,
    PushPlus,
    ServerChan,
    Smtp,
    Telegram,
    Discord,
    WeCom,
    Feishu,
    DingTalk,
}

impl NotificationChannelKind {
    pub fn from_plugin_key(key: &str) -> Option<Self> {
        match key {
            "bark-notify" => Some(Self::Bark),
            "gotify-notify" => Some(Self::Gotify),
            "ntfy-notify" => Some(Self::Ntfy),
            "pushplus-notify" => Some(Self::PushPlus),
            "serverchan-notify" => Some(Self::ServerChan),
            "smtp-notify" => Some(Self::Smtp),
            "telegram-notify" => Some(Self::Telegram),
            "discord-notify" => Some(Self::Discord),
            "wecom-notify" => Some(Self::WeCom),
            "feishu-notify" => Some(Self::Feishu),
            "dingtalk-notify" => Some(Self::DingTalk),
            _ => None,
        }
    }

    pub fn max_text_chars(&self) -> usize {
        match self {
            Self::Discord => 2000,
            Self::Smtp => 8000,
            _ => 4000,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NotificationChannelRequest {
    pub kind: NotificationChannelKind,
    pub endpoint_url: String,
    pub secret_token: Option<String>,
    pub signing_secret: Option<String>,
    pub target_id: Option<String>,
    pub proxy_url: Option<String>,
    pub input: PluginNotificationDeliveryInput,
}

/// Sign a Feishu custom bot webhook timestamp (`Base64(HMAC_SHA256(key = "{ts}\n{secret}", data = ""))`).
pub fn sign_feishu_webhook(timestamp_secs: i64, secret: &str) -> String {
    let key_material = format!("{timestamp_secs}\n{secret}");
    let key = hmac::Key::new(hmac::HMAC_SHA256, key_material.as_bytes());
    let sig = hmac::sign(&key, b"");
    base64::engine::general_purpose::STANDARD.encode(sig.as_ref())
}

/// Sign a DingTalk custom bot webhook timestamp (`URL_ENCODE(Base64(HMAC_SHA256(key = secret, data = "{ts_ms}\n{secret}")))`).
pub fn sign_dingtalk_webhook(timestamp_ms: i64, secret: &str) -> String {
    let string_to_sign = format!("{timestamp_ms}\n{secret}");
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let sig = hmac::sign(&key, string_to_sign.as_bytes());
    let b64 = base64::engine::general_purpose::STANDARD.encode(sig.as_ref());
    percent_encoding::utf8_percent_encode(&b64, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// Deliver a single one-way notification with URL/LAN validation, priority boost for `action`,
/// secret-redacted errors, 429 `Retry-After` parsing, and retryable vs permanent classification.
pub async fn deliver_outbound_notification(
    req: &NotificationChannelRequest,
) -> Result<PluginNotificationDeliveryOutcome, CoreError> {
    // Self-hosted channels enforce HTTPS on public hosts, allowing LAN HTTP only on local/RFC1918/Tailscale
    let allow_lan_http = matches!(
        req.kind,
        NotificationChannelKind::Bark
            | NotificationChannelKind::Gotify
            | NotificationChannelKind::Ntfy
            | NotificationChannelKind::Smtp
            | NotificationChannelKind::Feishu
            | NotificationChannelKind::DingTalk
            | NotificationChannelKind::WeCom
            | NotificationChannelKind::Telegram
            | NotificationChannelKind::Discord
            | NotificationChannelKind::PushPlus
            | NotificationChannelKind::ServerChan
    );
    let validated_url = validate_self_hosted_endpoint(&req.endpoint_url, allow_lan_http)?;

    let (title, body) =
        render_plain_notification(&req.input.title, &req.input.body, req.kind.max_text_chars());
    let is_action = req.input.category == NotificationCategory::Action;

    let mut known_secrets: Vec<&str> = Vec::new();
    known_secrets.push(req.endpoint_url.as_str());
    if let Some(ref s) = req.secret_token {
        known_secrets.push(s.as_str());
    }
    if let Some(ref s) = req.signing_secret {
        known_secrets.push(s.as_str());
    }

    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none());
    if req.kind == NotificationChannelKind::Telegram
        && let Some(ref proxy_raw) = req.proxy_url
        && !proxy_raw.trim().is_empty()
    {
        let proxy = reqwest::Proxy::all(proxy_raw).map_err(|e| {
            CoreError::validation("invalid_proxy_url", format!("Invalid Telegram proxy: {e}"))
        })?;
        builder = builder.proxy(proxy);
    }
    let client = builder.build().map_err(|e| {
        CoreError::unavailable("notify_client_init", format!("HTTP client error: {e}"))
    })?;

    let mut target_url = validated_url.to_string();
    let (payload, auth_bearer, extra_headers): (Value, Option<String>, Vec<(&str, String)>) =
        match req.kind {
            NotificationChannelKind::Bark => {
                let level = if is_action { "timeSensitive" } else { "active" };
                (
                    json!({
                        "title": title,
                        "body": body,
                        "device_key": req.secret_token.as_deref().unwrap_or_default(),
                        "level": level,
                    }),
                    None,
                    Vec::new(),
                )
            }
            NotificationChannelKind::Gotify => {
                let priority = if is_action { 8 } else { 5 };
                let mut hdrs = Vec::new();
                if let Some(ref tok) = req.secret_token {
                    hdrs.push(("X-Gotify-Key", tok.clone()));
                }
                (
                    json!({ "title": title, "message": body, "priority": priority }),
                    None,
                    hdrs,
                )
            }
            NotificationChannelKind::Ntfy => {
                let priority = if is_action { "4" } else { "3" };
                (
                    json!({
                        "topic": req.target_id.as_deref().unwrap_or("botseat"),
                        "title": title,
                        "message": body,
                        "priority": if is_action { 4 } else { 3 },
                    }),
                    req.secret_token.clone(),
                    vec![("X-Priority", priority.to_owned())],
                )
            }
            NotificationChannelKind::PushPlus => (
                json!({
                    "token": req.secret_token.as_deref().unwrap_or_default(),
                    "title": title,
                    "content": body,
                    "template": "txt",
                }),
                None,
                Vec::new(),
            ),
            NotificationChannelKind::ServerChan => {
                (json!({ "title": title, "desp": body }), None, Vec::new())
            }
            NotificationChannelKind::Smtp => (
                json!({
                    "to": req.target_id.as_deref().unwrap_or_default(),
                    "subject": title,
                    "text": body,
                }),
                req.secret_token.clone(),
                Vec::new(),
            ),
            NotificationChannelKind::Telegram => (
                json!({
                    "chat_id": req.target_id.as_deref().unwrap_or_default(),
                    "text": format!("{title}\n\n{body}"),
                }),
                None,
                Vec::new(),
            ),
            NotificationChannelKind::Discord => {
                let combined = format!("{title}\n{body}");
                let capped: String = combined.chars().take(2000).collect();
                (json!({ "content": capped }), None, Vec::new())
            }
            NotificationChannelKind::WeCom => (
                json!({
                    "msgtype": "text",
                    "text": { "content": format!("{title}\n{body}") },
                }),
                None,
                Vec::new(),
            ),
            NotificationChannelKind::Feishu => {
                let secret = req
                    .signing_secret
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CoreError::validation(
                            "feishu_signing_secret_required",
                            "Feishu group notifications strictly require FEISHU_WEBHOOK_SECRET",
                        )
                    })?;
                let ts = Utc::now().timestamp();
                let sign = sign_feishu_webhook(ts, secret);
                (
                    json!({
                        "timestamp": ts.to_string(),
                        "sign": sign,
                        "msg_type": "text",
                        "content": { "text": format!("{title}\n{body}") },
                    }),
                    None,
                    Vec::new(),
                )
            }
            NotificationChannelKind::DingTalk => {
                let secret = req
                    .signing_secret
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CoreError::validation(
                            "dingtalk_signing_secret_required",
                            "DingTalk group notifications strictly require DINGTALK_WEBHOOK_SECRET",
                        )
                    })?;
                let ts_ms = Utc::now().timestamp_millis();
                let sign = sign_dingtalk_webhook(ts_ms, secret);
                let sep = if target_url.contains('?') { '&' } else { '?' };
                target_url = format!("{target_url}{sep}timestamp={ts_ms}&sign={sign}");
                (
                    json!({
                        "msgtype": "text",
                        "text": { "content": format!("{title}\n{body}") },
                    }),
                    None,
                    Vec::new(),
                )
            }
        };

    let mut request = client.post(&target_url).json(&payload);
    if let Some(bearer) = auth_bearer {
        request = request.bearer_auth(bearer);
    }
    for (k, v) in extra_headers {
        request = request.header(k, v);
    }

    let resp = match request.send().await {
        Ok(r) => r,
        Err(e) => {
            return Ok(PluginNotificationDeliveryOutcome {
                sent: false,
                retryable: true,
                retry_after_seconds: None,
                error: Some(redact_text(&e.to_string(), &known_secrets)),
            });
        }
    };

    let status = resp.status();
    let retry_after = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let resp_text = resp.text().await.unwrap_or_default();
    let safe_resp = redact_text(
        &resp_text.chars().take(200).collect::<String>(),
        &known_secrets,
    );

    if status.is_success() {
        // Check platform-specific non-zero error codes in JSON body (e.g. Feishu/DingTalk/WeCom)
        if let Ok(v) = serde_json::from_str::<Value>(&resp_text) {
            let errcode = v
                .get("errcode")
                .or_else(|| v.get("code"))
                .and_then(Value::as_i64);
            if let Some(code) = errcode
                && code != 0
                && code != 200
            {
                let retryable = matches!(code, 429 | 130101 | 9499);
                return Ok(PluginNotificationDeliveryOutcome {
                    sent: false,
                    retryable,
                    retry_after_seconds: retry_after,
                    error: Some(format!("Channel returned error code {code}: {safe_resp}")),
                });
            }
        }
        return Ok(PluginNotificationDeliveryOutcome {
            sent: true,
            retryable: false,
            retry_after_seconds: None,
            error: None,
        });
    }

    let retryable = status.as_u16() == 429 || status.is_server_error();
    Ok(PluginNotificationDeliveryOutcome {
        sent: false,
        retryable,
        retry_after_seconds: retry_after,
        error: Some(format!("HTTP {status}: {safe_resp}")),
    })
}
