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
            Self::Bark => 1000,
            Self::DingTalk => 600,
            Self::Discord => 1800,
            Self::Smtp => 5000,
            _ => 2000,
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

fn read_notify_cfg(values: &Value, secrets: &Value, key: &str, allow_env: bool) -> Option<String> {
    values
        .get(key)
        .or_else(|| secrets.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            if allow_env {
                std::env::var(key)
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            } else {
                None
            }
        })
}

fn append_path_suffix(raw: &str, suffix: &str) -> String {
    let trimmed = raw.trim();
    if let Ok(mut parsed) = url::Url::parse(trimmed) {
        let path = parsed.path().trim_end_matches('/');
        if !path.ends_with(suffix) {
            parsed.set_path(&format!("{path}{suffix}"));
        }
        return parsed.to_string();
    }
    trimmed.to_owned()
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

/// Shared request builder used by BOTH `POST /notifications/test` and runtime `deliver_notification`
/// so that channel endpoint resolution, default URLs, and required credential validation stay
/// strictly identical across test and real delivery.
pub fn build_notification_channel_request(
    kind: NotificationChannelKind,
    values: &Value,
    secrets: &Value,
    allow_env_fallback: bool,
    input: PluginNotificationDeliveryInput,
) -> Result<NotificationChannelRequest, CoreError> {
    let get = |key: &str| read_notify_cfg(values, secrets, key, allow_env_fallback);
    let missing = |field: &str| {
        CoreError::validation(
            "notification_credential_missing",
            format!("Notification channel is missing required field '{field}'"),
        )
    };

    let (endpoint_url, secret_token, signing_secret, target_id, proxy_url) = match kind {
        NotificationChannelKind::Bark => {
            let device_key = get("BARK_DEVICE_KEY")
                .or_else(|| get("TOKEN"))
                .ok_or_else(|| missing("BARK_DEVICE_KEY"))?;
            let raw_server =
                get("BARK_SERVER_URL").unwrap_or_else(|| "https://api.day.app".to_owned());
            let endpoint = append_path_suffix(&raw_server, "/push");
            (endpoint, Some(device_key), None, None, None)
        }
        NotificationChannelKind::Gotify => {
            let raw_server =
                get("GOTIFY_SERVER_URL").ok_or_else(|| missing("GOTIFY_SERVER_URL"))?;
            let endpoint = append_path_suffix(&raw_server, "/message");
            let token = get("GOTIFY_APP_TOKEN")
                .or_else(|| get("TOKEN"))
                .ok_or_else(|| missing("GOTIFY_APP_TOKEN"))?;
            (endpoint, Some(token), None, None, None)
        }
        NotificationChannelKind::Ntfy => {
            let topic = get("NTFY_TOPIC").ok_or_else(|| missing("NTFY_TOPIC"))?;
            let endpoint = get("NTFY_SERVER_URL").unwrap_or_else(|| "https://ntfy.sh".to_owned());
            let token = get("NTFY_ACCESS_TOKEN").or_else(|| get("TOKEN"));
            (endpoint, token, None, Some(topic), None)
        }
        NotificationChannelKind::PushPlus => {
            let token = get("PUSHPLUS_TOKEN")
                .or_else(|| get("TOKEN"))
                .ok_or_else(|| missing("PUSHPLUS_TOKEN"))?;
            let endpoint =
                get("WEBHOOK_URL").unwrap_or_else(|| "https://www.pushplus.plus/send".to_owned());
            (endpoint, Some(token), None, None, None)
        }
        NotificationChannelKind::ServerChan => {
            let send_key = get("SERVERCHAN_SENDKEY")
                .or_else(|| get("SERVERCHAN_SEND_KEY"))
                .or_else(|| get("TOKEN"))
                .ok_or_else(|| missing("SERVERCHAN_SENDKEY"))?;
            let endpoint = get("WEBHOOK_URL")
                .unwrap_or_else(|| format!("https://sctapi.ftqq.com/{send_key}.send"));
            (endpoint, Some(send_key), None, None, None)
        }
        NotificationChannelKind::Telegram => {
            let bot_token = get("TELEGRAM_BOT_TOKEN")
                .or_else(|| get("TOKEN"))
                .ok_or_else(|| missing("TELEGRAM_BOT_TOKEN"))?;
            let chat_id = get("TELEGRAM_CHAT_ID").ok_or_else(|| missing("TELEGRAM_CHAT_ID"))?;
            let endpoint = get("WEBHOOK_URL")
                .unwrap_or_else(|| format!("https://api.telegram.org/bot{bot_token}/sendMessage"));
            let proxy = get("TELEGRAM_PROXY_URL");
            (endpoint, Some(bot_token), None, Some(chat_id), proxy)
        }
        NotificationChannelKind::Smtp => {
            let endpoint = get("SMTP_HOST")
                .or_else(|| get("WEBHOOK_URL"))
                .ok_or_else(|| missing("SMTP_HOST"))?;
            let to = get("SMTP_TO").ok_or_else(|| missing("SMTP_TO"))?;
            let password = get("SMTP_PASSWORD").or_else(|| get("TOKEN"));
            (endpoint, password, None, Some(to), None)
        }
        NotificationChannelKind::Discord => {
            let endpoint = get("DISCORD_WEBHOOK_URL")
                .or_else(|| get("WEBHOOK_URL"))
                .ok_or_else(|| missing("DISCORD_WEBHOOK_URL"))?;
            (endpoint, None, None, None, None)
        }
        NotificationChannelKind::WeCom => {
            if let Some(key_or_url) = get("WECOM_WEBHOOK_KEY") {
                if key_or_url.starts_with("http://") || key_or_url.starts_with("https://") {
                    (key_or_url, None, None, None, None)
                } else {
                    let endpoint = format!(
                        "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key={key_or_url}"
                    );
                    (endpoint, Some(key_or_url), None, None, None)
                }
            } else {
                let endpoint = get("WECOM_WEBHOOK_URL")
                    .or_else(|| get("WEBHOOK_URL"))
                    .ok_or_else(|| missing("WECOM_WEBHOOK_URL"))?;
                (endpoint, None, None, None, None)
            }
        }
        NotificationChannelKind::Feishu => {
            let endpoint = get("FEISHU_WEBHOOK_URL")
                .or_else(|| get("WEBHOOK_URL"))
                .ok_or_else(|| missing("FEISHU_WEBHOOK_URL"))?;
            let secret =
                get("FEISHU_WEBHOOK_SECRET").ok_or_else(|| missing("FEISHU_WEBHOOK_SECRET"))?;
            (endpoint, None, Some(secret), None, None)
        }
        NotificationChannelKind::DingTalk => {
            let endpoint = get("DINGTALK_WEBHOOK_URL")
                .or_else(|| get("WEBHOOK_URL"))
                .ok_or_else(|| missing("DINGTALK_WEBHOOK_URL"))?;
            let secret =
                get("DINGTALK_WEBHOOK_SECRET").ok_or_else(|| missing("DINGTALK_WEBHOOK_SECRET"))?;
            (endpoint, None, Some(secret), None, None)
        }
    };

    Ok(NotificationChannelRequest {
        kind,
        endpoint_url,
        secret_token,
        signing_secret,
        target_id,
        proxy_url,
        input,
    })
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

    let degraded_body = botseat_core::chat::render_plain_fallback(&req.input.body);
    let (title, body) =
        render_plain_notification(&req.input.title, &degraded_body, req.kind.max_text_chars());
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
                        "group": "BotSeat",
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
            NotificationChannelKind::Telegram => {
                let raw_chat = req.target_id.as_deref().unwrap_or_default().trim();
                let chat_id_val = raw_chat
                    .parse::<i64>()
                    .map(Value::from)
                    .unwrap_or_else(|_| Value::from(raw_chat));
                let text: String = if body.is_empty() {
                    title.clone()
                } else {
                    format!("{title}\n\n{body}")
                }
                .chars()
                .take(4096)
                .collect();
                (
                    json!({
                        "chat_id": chat_id_val,
                        "text": text,
                        "disable_web_page_preview": true,
                    }),
                    None,
                    Vec::new(),
                )
            }
            NotificationChannelKind::Discord => {
                let combined = if body.is_empty() {
                    format!("**{title}**")
                } else {
                    format!("**{title}**\n{body}")
                };
                let capped: String = combined.chars().take(2000).collect();
                (
                    json!({
                        "content": capped,
                        "username": "BotSeat",
                        "allowed_mentions": { "parse": [] },
                    }),
                    None,
                    Vec::new(),
                )
            }
            NotificationChannelKind::WeCom => {
                let full = if body.is_empty() {
                    title.clone()
                } else {
                    format!("{title}\n\n{body}")
                };
                // WeCom text content is strictly capped at 2,048 UTF-8 bytes.
                let capped = truncate_utf8_bytes(&full, 2048);
                (
                    json!({
                        "msgtype": "text",
                        "text": { "content": capped },
                    }),
                    None,
                    Vec::new(),
                )
            }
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
                        "msg_type": "post",
                        "content": {
                            "post": {
                                "zh_cn": {
                                    "title": title,
                                    "content": [[{ "tag": "text", "text": body }]],
                                }
                            }
                        },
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
                let content = if body.is_empty() {
                    title.clone()
                } else {
                    format!("{title}\n\n{body}")
                };
                (
                    json!({
                        "msgtype": "text",
                        "text": { "content": content },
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
    let header_retry_after = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let resp_text = resp.text().await.unwrap_or_default();
    let safe_resp = redact_text(
        &resp_text.chars().take(200).collect::<String>(),
        &known_secrets,
    );
    let parsed_body = serde_json::from_str::<Value>(&resp_text).ok();
    let body_retry_after = parsed_body.as_ref().and_then(|v| {
        v.get("parameters")
            .and_then(|p| p.get("retry_after"))
            .or_else(|| v.get("retry_after"))
            .and_then(|n| n.as_u64().or_else(|| n.as_f64().map(|f| f.ceil() as u64)))
            .map(|s| s.clamp(1, 86_400))
    });
    let retry_after = header_retry_after.or(body_retry_after);

    if status.is_success() {
        // Check platform-specific non-zero error codes in JSON body (Feishu/DingTalk/WeCom/Gotify/Telegram/ntfy)
        if let Some(ref v) = parsed_body {
            if v.get("ok").and_then(Value::as_bool) == Some(false) {
                let code = v.get("error_code").and_then(Value::as_i64).unwrap_or(-1);
                return Ok(PluginNotificationDeliveryOutcome {
                    sent: false,
                    retryable: code == 429,
                    retry_after_seconds: retry_after,
                    error: Some(format!("Channel returned error code {code}: {safe_resp}")),
                });
            }
            let errcode = v
                .get("errcode")
                .or_else(|| v.get("code"))
                .or_else(|| v.get("errorCode"))
                .or_else(|| v.get("error_code"))
                .and_then(Value::as_i64);
            if let Some(code) = errcode
                && code != 0
                && code != 200
            {
                // Aligned with OutcomeGo per-channel rate limit codes:
                // 429 (generic), 11232 (Feishu), 45009 (DingTalk/WeCom), 42900..=42999 (ntfy).
                let retryable =
                    matches!(code, 429 | 11232 | 45009 | 130101) || (42900..=42999).contains(&code);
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
