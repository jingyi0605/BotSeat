//! Native Rust implementations for Communication Connectors (#1 WeChat iLink, #2 Feishu,
//! #3 DingTalk, #4 Email IMAP/SMTP) with offline-testable protocol contracts (`FP-074`).

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use aes::Aes128;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit, generic_array::GenericArray};
use botseat_core::CoreError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::manifest::{RuntimeAssetPin, verify_runtime_asset_bytes};
use crate::redactor::redact_text;
use crate::url_guard::validate_wechat_ilink_url;

// =============================================================================
// #1 WeChat iLink (AES-128-ECB media crypto, 500/1GiB disk queue, 1800-char chunking, 60s/20 limit)
// =============================================================================

pub const WECHAT_MAX_CHUNK_CHARS: usize = 1_800;
pub const WECHAT_MAX_QR_REFRESHES: u32 = 3;
pub const WECHAT_QUEUE_MAX_MESSAGES: usize = 500;
pub const WECHAT_QUEUE_MAX_BYTES: usize = 1024 * 1024 * 1024; // 1 GiB
pub const WECHAT_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
pub const WECHAT_RATE_LIMIT_MAX_MSGS: usize = 20;

/// Encrypt media bytes using AES-128-ECB with PKCS#7 padding (WeChat iLink CDN format).
pub fn wechat_aes128_ecb_encrypt(key: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let pad_len = 16 - (plaintext.len() % 16);
    let mut buf = Vec::with_capacity(plaintext.len() + pad_len);
    buf.extend_from_slice(plaintext);
    buf.resize(plaintext.len() + pad_len, pad_len as u8);

    for chunk in buf.chunks_exact_mut(16) {
        let block = GenericArray::from_mut_slice(chunk);
        cipher.encrypt_block(block);
    }
    buf
}

/// Decrypt AES-128-ECB + PKCS#7 padded WeChat iLink media bytes.
pub fn wechat_aes128_ecb_decrypt(key: &[u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>, CoreError> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(CoreError::validation(
            "wechat_media_decrypt_failed",
            "WeChat media ciphertext length must be a non-zero multiple of 16 bytes",
        ));
    }
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let mut buf = ciphertext.to_vec();
    for chunk in buf.chunks_exact_mut(16) {
        let block = GenericArray::from_mut_slice(chunk);
        cipher.decrypt_block(block);
    }
    let pad_len = *buf.last().unwrap() as usize;
    if pad_len == 0 || pad_len > 16 || pad_len > buf.len() {
        return Err(CoreError::validation(
            "wechat_media_decrypt_failed",
            "Invalid PKCS#7 padding in WeChat media payload",
        ));
    }
    if !buf[buf.len() - pad_len..]
        .iter()
        .all(|&b| b as usize == pad_len)
    {
        return Err(CoreError::validation(
            "wechat_media_decrypt_failed",
            "Corrupted PKCS#7 padding in WeChat media payload",
        ));
    }
    buf.truncate(buf.len() - pad_len);
    Ok(buf)
}

/// Split long outbound WeChat messages into chunks of at most `1,800` characters.
pub fn wechat_split_chunks(text: &str) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(WECHAT_MAX_CHUNK_CHARS)
        .map(|slice| slice.iter().collect())
        .collect()
}

/// Backpressure queue capped at 500 messages and 1 GiB total bytes.
#[derive(Debug, Default)]
pub struct WechatDiskQueue {
    items: VecDeque<(String, Vec<u8>)>,
    total_bytes: usize,
    max_items: usize,
    max_bytes: usize,
}

impl WechatDiskQueue {
    pub fn new(max_items: usize, max_bytes: usize) -> Self {
        Self {
            items: VecDeque::new(),
            total_bytes: 0,
            max_items,
            max_bytes,
        }
    }

    pub fn push(&mut self, id: String, payload: Vec<u8>) -> Result<(), CoreError> {
        if self.items.len() >= self.max_items
            || self.total_bytes.saturating_add(payload.len()) > self.max_bytes
        {
            return Err(CoreError::conflict(
                "wechat_queue_backpressure",
                "WeChat disk queue backpressure limit reached",
            ));
        }
        self.total_bytes = self.total_bytes.saturating_add(payload.len());
        self.items.push_back((id, payload));
        Ok(())
    }

    pub fn pop(&mut self) -> Option<(String, Vec<u8>)> {
        let popped = self.items.pop_front()?;
        self.total_bytes = self.total_bytes.saturating_sub(popped.1.len());
        Some(popped)
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Sliding-window rate limiter enforcing 20 messages per 60 seconds.
#[derive(Debug, Default)]
pub struct WechatRateLimiter {
    timestamps: VecDeque<Instant>,
}

impl WechatRateLimiter {
    pub fn check_and_record(&mut self, now: Instant) -> Result<(), CoreError> {
        while let Some(&front) = self.timestamps.front() {
            if now.duration_since(front) >= WECHAT_RATE_LIMIT_WINDOW {
                self.timestamps.pop_front();
            } else {
                break;
            }
        }
        if self.timestamps.len() >= WECHAT_RATE_LIMIT_MAX_MSGS {
            return Err(CoreError::unavailable(
                "wechat_rate_limited",
                "WeChat outbound rate limit exceeded (20 messages / 60s)",
            ));
        }
        self.timestamps.push_back(now);
        Ok(())
    }
}

/// WeChat iLink protocol client (supports real `https://*.weixin.qq.com` or local Simulator URL in tests).
#[derive(Debug, Clone)]
pub struct WechatIlinkClient {
    base_url: String,
    bot_token: Option<String>,
    strict_domain_check: bool,
    client: reqwest::Client,
}

impl WechatIlinkClient {
    pub fn production(base_url: &str, bot_token: Option<String>) -> Result<Self, CoreError> {
        let parsed = validate_wechat_ilink_url(base_url)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("wechat_client_init", e.to_string()))?;
        Ok(Self {
            base_url: parsed.as_str().trim_end_matches('/').to_owned(),
            bot_token,
            strict_domain_check: true,
            client,
        })
    }

    /// Simulator constructor for localhost offline E2E testing (still enforces zero redirects).
    pub fn for_simulator(
        base_url: impl Into<String>,
        bot_token: Option<String>,
    ) -> Result<Self, CoreError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| CoreError::unavailable("wechat_client_init", e.to_string()))?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            bot_token,
            strict_domain_check: false,
            client,
        })
    }

    fn verify_url(&self, full_url: &str) -> Result<(), CoreError> {
        if self.strict_domain_check {
            validate_wechat_ilink_url(full_url)?;
        }
        Ok(())
    }

    pub async fn start_qr_link(&self) -> Result<Value, CoreError> {
        let url = format!("{}/ilink/qr/start", self.base_url);
        self.verify_url(&url)?;
        let resp = self
            .client
            .post(&url)
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wechat_qr_failed", e.to_string()))?;
        resp.json()
            .await
            .map_err(|e| CoreError::unavailable("wechat_qr_failed", e.to_string()))
    }

    pub async fn poll_updates(&self, cursor: Option<&str>) -> Result<Value, CoreError> {
        let url = format!("{}/ilink/getupdates", self.base_url);
        self.verify_url(&url)?;
        let mut req = self
            .client
            .post(&url)
            .json(&json!({ "cursor": cursor.unwrap_or_default() }));
        if let Some(ref tok) = self.bot_token {
            req = req.bearer_auth(tok);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wechat_poll_failed", e.to_string()))?;
        let val: Value = resp
            .json()
            .await
            .map_err(|e| CoreError::unavailable("wechat_poll_failed", e.to_string()))?;
        if val.get("errcode").and_then(Value::as_i64) == Some(-14) {
            return Err(CoreError::unauthorized(
                "wechat_session_expired",
                "WeChat iLink session expired (-14); re-link required",
            ));
        }
        Ok(val)
    }

    pub async fn send_text_chunks(
        &self,
        peer_id: &str,
        text: &str,
    ) -> Result<Vec<String>, CoreError> {
        let url = format!("{}/ilink/sendmessage", self.base_url);
        self.verify_url(&url)?;
        let chunks = wechat_split_chunks(text);
        let mut message_ids = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            let mut req = self.client.post(&url).json(&json!({
                "peerId": peer_id,
                "text": chunk,
            }));
            if let Some(ref tok) = self.bot_token {
                req = req.bearer_auth(tok);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| CoreError::unavailable("wechat_send_failed", e.to_string()))?;
            let val: Value = resp
                .json()
                .await
                .map_err(|e| CoreError::unavailable("wechat_send_failed", e.to_string()))?;
            message_ids.push(
                val.get("messageId")
                    .or_else(|| val.get("message_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("ok")
                    .to_owned(),
            );
        }
        Ok(message_ids)
    }

    pub async fn finish_qr_link(&self, session_id: &str) -> Result<Value, CoreError> {
        let url = format!("{}/ilink/qr/finish", self.base_url);
        self.verify_url(&url)?;
        let resp = self
            .client
            .post(&url)
            .json(&json!({ "sessionId": session_id }))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wechat_qr_failed", e.to_string()))?;
        resp.json()
            .await
            .map_err(|e| CoreError::unavailable("wechat_qr_failed", e.to_string()))
    }

    pub async fn qr_link_status(&self) -> Result<Value, CoreError> {
        let url = format!("{}/ilink/qr/status", self.base_url);
        self.verify_url(&url)?;
        let mut req = self.client.get(&url);
        if let Some(ref tok) = self.bot_token {
            req = req.bearer_auth(tok);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wechat_status_failed", e.to_string()))?;
        resp.json()
            .await
            .map_err(|e| CoreError::unavailable("wechat_status_failed", e.to_string()))
    }

    pub async fn cancel_qr_link(&self, session_id: &str) -> Result<Value, CoreError> {
        let url = format!("{}/ilink/qr/cancel", self.base_url);
        self.verify_url(&url)?;
        let resp = self
            .client
            .post(&url)
            .json(&json!({ "sessionId": session_id }))
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wechat_qr_failed", e.to_string()))?;
        resp.json()
            .await
            .map_err(|e| CoreError::unavailable("wechat_qr_failed", e.to_string()))
    }

    pub async fn remove_account(&self) -> Result<Value, CoreError> {
        let url = format!("{}/ilink/account/remove", self.base_url);
        self.verify_url(&url)?;
        let mut req = self.client.post(&url);
        if let Some(ref tok) = self.bot_token {
            req = req.bearer_auth(tok);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| CoreError::unavailable("wechat_remove_failed", e.to_string()))?;
        if !resp.status().is_success() {
            return Ok(json!({ "removed": true }));
        }
        Ok(resp
            .json()
            .await
            .unwrap_or_else(|_| json!({ "removed": true })))
    }

    pub fn connection_status(&self, peers_count: usize) -> Value {
        let linked = self
            .bot_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty());
        json!({
            "status": if linked { "linked" } else { "unlinked" },
            "linked": linked,
            "receiving": linked,
            "knownPeers": peers_count,
            "baseUrl": self.base_url,
        })
    }
}

/// WeChat reply tokens are believed good for 24h; keep one hour of margin like the original.
const WECHAT_REPLY_WINDOW_HOURS: i64 = 23;

/// Row tuple from `external_channel_mappings`: `(external_chat_id, last_inbound_at, updated_at)`.
pub type ObservedPeerRow = (
    String,
    Option<chrono::DateTime<chrono::Utc>>,
    chrono::DateTime<chrono::Utc>,
);

/// Merge observed chat peers (`external_channel_mappings` rows) into connector `values` as
/// `_botseatPeers`. The DB only knows that a peer was seen, so `displayName` falls back to the id and
/// `isAccountOwner` stays `false` unless the owner is declared through the `*_OWNER_*` config keys.
pub fn inject_observed_peers(
    values: &Value,
    plugin_key: &str,
    rows: &[ObservedPeerRow],
    now: chrono::DateTime<chrono::Utc>,
) -> Value {
    let mut out = if values.is_object() {
        values.clone()
    } else {
        json!({})
    };
    let peers: Vec<Value> = rows
        .iter()
        .map(|(peer_id, last_inbound, updated)| {
            let observed = last_inbound.unwrap_or(*updated);
            let can_reply = if plugin_key == "wechat" {
                last_inbound
                    .is_some_and(|t| now - t < chrono::Duration::hours(WECHAT_REPLY_WINDOW_HOURS))
            } else {
                true
            };
            json!({
                "peerId": peer_id,
                "displayName": peer_id,
                "lastObservedAt": observed.to_rfc3339(),
                "isAccountOwner": false,
                "canReply": can_reply,
            })
        })
        .collect();
    if let Some(obj) = out.as_object_mut() {
        obj.insert("_botseatPeers".to_owned(), Value::Array(peers));
    }
    out
}

/// Pick the peer a notification should go to: the declared owner when known, otherwise the most
/// recently observed peer (the chat the owner most recently wrote from).
pub fn pick_notification_peer(values: &Value) -> Option<String> {
    let all = list_external_peers(values, &json!({ "limit": 100 }));
    let peers = all.get("peers")?.as_array()?;
    let best = peers.iter().max_by_key(|p| {
        (
            p.get("isAccountOwner")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            p.get("lastObservedAt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        )
    })?;
    best.get("peerId")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Paginate observed external messaging peers (`list_peers`) matching `OutcomeGo`'s
/// `ExternalListPeersResult { peers, nextAfterPeerId }` contract.
pub fn list_external_peers(values: &Value, args: &Value) -> Value {
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 100) as usize;
    let after_peer_id = args
        .get("afterPeerId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut peers: Vec<Value> = values
        .get("_botseatPeers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    // Also include explicit paired owner hints when present in config values
    for (key, display) in [
        ("WECHAT_OWNER_PEER_ID", "WeChat Owner"),
        ("FEISHU_OWNER_OPEN_ID", "Feishu Owner"),
        ("DINGTALK_OWNER_STAFF_ID", "DingTalk Owner"),
    ] {
        if let Some(pid) = values
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && !peers
                .iter()
                .any(|p| p.get("peerId").and_then(Value::as_str) == Some(pid))
        {
            peers.push(json!({
                "peerId": pid,
                "displayName": display,
                "lastObservedAt": Value::Null,
                "isAccountOwner": true,
                "canReply": true,
            }));
        }
    }

    peers.sort_by(|a, b| {
        a.get("peerId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("peerId").and_then(Value::as_str).unwrap_or(""))
    });
    if let Some(after) = after_peer_id {
        peers.retain(|p| p.get("peerId").and_then(Value::as_str).unwrap_or("") > after);
    }
    let has_more = peers.len() > limit;
    peers.truncate(limit);
    let next_after = if has_more {
        peers
            .last()
            .and_then(|p| p.get("peerId"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    } else {
        None
    };
    json!({
        "peers": peers,
        "nextAfterPeerId": next_after,
    })
}

// =============================================================================
// #2 Feishu Bot & #3 DingTalk Bot / Workspace
// =============================================================================

#[derive(Debug, Clone)]
pub struct FeishuClient {
    pub api_base: String,
    pub app_id: String,
    pub app_secret: String,
    client: reqwest::Client,
}

impl FeishuClient {
    pub fn new(
        api_base: impl Into<String>,
        app_id: impl Into<String>,
        app_secret: impl Into<String>,
    ) -> Result<Self, CoreError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| CoreError::unavailable("feishu_client_init", e.to_string()))?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            app_id: app_id.into(),
            app_secret: app_secret.into(),
            client,
        })
    }

    /// Verify a one-time pairing code submitted by the Feishu account owner.
    pub fn verify_owner_pairing_code(expected: &str, provided: &str) -> bool {
        !expected.trim().is_empty() && expected.trim() == provided.trim()
    }

    async fn fetch_tenant_access_token(&self) -> Option<String> {
        let url = format!(
            "{}/open-apis/auth/v3/tenant_access_token/internal",
            self.api_base
        );
        let resp = self
            .client
            .post(&url)
            .json(&json!({
                "app_id": self.app_id,
                "app_secret": self.app_secret,
            }))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let val: Value = resp.json().await.ok()?;
        if val.get("code").and_then(Value::as_i64) == Some(0) {
            val.get("tenant_access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        } else {
            None
        }
    }

    pub async fn list_chats(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> Result<Value, CoreError> {
        let token = self.fetch_tenant_access_token().await;
        let mut url = format!(
            "{}/open-apis/im/v1/chats?page_size={}",
            self.api_base,
            limit.clamp(1, 100)
        );
        if let Some(page_token) = after_id.map(str::trim).filter(|s| !s.is_empty()) {
            let clean = page_token.strip_prefix("groups:").unwrap_or(page_token);
            url.push_str(&format!(
                "&page_token={}",
                percent_encoding::utf8_percent_encode(clean, percent_encoding::NON_ALPHANUMERIC)
            ));
        }
        let mut req = self.client.get(&url).header("X-App-Id", &self.app_id);
        if let Some(ref tok) = token {
            req = req.bearer_auth(tok);
        }
        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "feishu_list_chats_failed",
                redact_text(&e.to_string(), &[&self.app_secret]),
            )
        })?;
        let status = resp.status();
        let raw_body = resp.text().await.map_err(|e| {
            CoreError::unavailable(
                "feishu_list_chats_failed",
                redact_text(&e.to_string(), &[&self.app_secret]),
            )
        })?;
        if !status.is_success() {
            let safe = redact_text(&raw_body, &[&self.app_secret]);
            return Err(if matches!(status.as_u16(), 401 | 403) {
                CoreError::unauthorized(
                    "feishu_unauthorized",
                    format!("Feishu list_chats HTTP {}: {safe}", status.as_u16()),
                )
            } else {
                CoreError::unavailable(
                    "feishu_list_chats_failed",
                    format!("Feishu list_chats HTTP {}: {safe}", status.as_u16()),
                )
            });
        }
        let val: Value = serde_json::from_str(&raw_body)
            .map_err(|e| CoreError::unavailable("feishu_list_chats_failed", e.to_string()))?;
        if let Some(code) = val.get("code").and_then(Value::as_i64)
            && code != 0
        {
            let msg = val
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(CoreError::unavailable(
                "feishu_api_error",
                redact_text(
                    &format!("Feishu API error {code}: {msg}"),
                    &[&self.app_secret],
                ),
            ));
        }
        let data = val.get("data").unwrap_or(&val);
        let chats: Vec<Value> = data
            .get("items")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| {
                let cid = item.get("chat_id").and_then(Value::as_str)?;
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(cid);
                Some(json!({ "id": cid, "name": name, "kind": "group" }))
            })
            .collect();
        let next_after = if data.get("has_more").and_then(Value::as_bool) == Some(true) {
            data.get("page_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|pt| format!("groups:{pt}"))
        } else {
            None
        };
        Ok(json!({
            "chats": chats,
            "nextAfterId": next_after,
        }))
    }

    pub async fn send_direct_message(
        &self,
        open_id: &str,
        text: &str,
    ) -> Result<String, CoreError> {
        let token = self.fetch_tenant_access_token().await;
        let url = format!(
            "{}/open-apis/im/v1/messages?receive_id_type=open_id",
            self.api_base
        );
        let mut req = self
            .client
            .post(&url)
            .header("X-App-Id", &self.app_id)
            .json(&json!({
                "receive_id": open_id,
                "msg_type": "text",
                "content": json!({"text": text}).to_string(),
            }));
        if let Some(ref tok) = token {
            req = req.bearer_auth(tok);
        }
        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "feishu_send_failed",
                redact_text(&e.to_string(), &[&self.app_secret]),
            )
        })?;
        let status = resp.status();
        let raw_body = resp.text().await.map_err(|e| {
            CoreError::unavailable(
                "feishu_send_failed",
                redact_text(&e.to_string(), &[&self.app_secret]),
            )
        })?;
        if !status.is_success() {
            let safe = redact_text(&raw_body, &[&self.app_secret]);
            return Err(if matches!(status.as_u16(), 401 | 403) {
                CoreError::unauthorized(
                    "feishu_unauthorized",
                    format!("Feishu send HTTP {}: {safe}", status.as_u16()),
                )
            } else {
                CoreError::unavailable(
                    "feishu_send_failed",
                    format!("Feishu send HTTP {}: {safe}", status.as_u16()),
                )
            });
        }
        let val: Value = serde_json::from_str(&raw_body)
            .map_err(|e| CoreError::unavailable("feishu_send_failed", e.to_string()))?;
        if let Some(code) = val.get("code").and_then(Value::as_i64)
            && code != 0
        {
            let msg = val
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(CoreError::unavailable(
                "feishu_api_error",
                redact_text(
                    &format!("Feishu API error {code}: {msg}"),
                    &[&self.app_secret],
                ),
            ));
        }
        Ok(val
            .get("data")
            .and_then(|d| d.get("message_id"))
            .and_then(Value::as_str)
            .unwrap_or("feishu-msg")
            .to_owned())
    }
}

#[derive(Debug, Clone)]
pub struct DingTalkClient {
    pub api_base: String,
    pub client_id: String,
    pub client_secret: String,
    client: reqwest::Client,
}

impl DingTalkClient {
    pub fn new(
        api_base: impl Into<String>,
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
    ) -> Result<Self, CoreError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| CoreError::unavailable("dingtalk_client_init", e.to_string()))?;
        Ok(Self {
            api_base: api_base.into().trim_end_matches('/').to_owned(),
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            client,
        })
    }

    /// Verify pinned `dws` binary archive SHA-256 before execution.
    pub fn verify_dws_binary(pin: &RuntimeAssetPin, bytes: &[u8]) -> Result<(), CoreError> {
        verify_runtime_asset_bytes(pin, bytes)
    }

    async fn fetch_access_token(&self) -> Option<String> {
        let url = format!("{}/v1.0/oauth2/accessToken", self.api_base);
        let resp = self
            .client
            .post(&url)
            .json(&json!({
                "appKey": self.client_id,
                "appSecret": self.client_secret,
            }))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let val: Value = resp.json().await.ok()?;
        val.get("accessToken")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    pub async fn send_stream_reply(
        &self,
        conversation_id: &str,
        text: &str,
    ) -> Result<String, CoreError> {
        self.send_stream_reply_with_robot(conversation_id, text, None)
            .await
    }

    pub async fn send_stream_reply_with_robot(
        &self,
        conversation_id: &str,
        text: &str,
        robot_code: Option<&str>,
    ) -> Result<String, CoreError> {
        let token = self.fetch_access_token().await;
        let url = format!("{}/v1.0/robot/oToMessages/batchSend", self.api_base);
        let mut body = json!({
            "conversationId": conversation_id,
            "userIds": [conversation_id],
            "msgKey": "sampleText",
            "msgParam": json!({ "content": text }).to_string(),
            "text": text,
        });
        if let Some(rc) = robot_code.map(str::trim).filter(|s| !s.is_empty()) {
            body["robotCode"] = json!(rc);
        }
        let mut req = self
            .client
            .post(&url)
            .header("X-Client-Id", &self.client_id)
            .json(&body);
        if let Some(ref tok) = token {
            req = req.header("x-acs-dingtalk-access-token", tok);
        }
        let resp = req.send().await.map_err(|e| {
            CoreError::unavailable(
                "dingtalk_send_failed",
                redact_text(&e.to_string(), &[&self.client_secret]),
            )
        })?;
        let status = resp.status();
        let raw_body = resp.text().await.map_err(|e| {
            CoreError::unavailable(
                "dingtalk_send_failed",
                redact_text(&e.to_string(), &[&self.client_secret]),
            )
        })?;
        if !status.is_success() {
            let safe = redact_text(&raw_body, &[&self.client_secret]);
            return Err(if matches!(status.as_u16(), 401 | 403) {
                CoreError::unauthorized(
                    "dingtalk_unauthorized",
                    format!("DingTalk send HTTP {}: {safe}", status.as_u16()),
                )
            } else {
                CoreError::unavailable(
                    "dingtalk_send_failed",
                    format!("DingTalk send HTTP {}: {safe}", status.as_u16()),
                )
            });
        }
        let val: Value = serde_json::from_str(&raw_body)
            .map_err(|e| CoreError::unavailable("dingtalk_send_failed", e.to_string()))?;
        if let Some(errcode) = val.get("errcode").and_then(Value::as_i64)
            && errcode != 0
        {
            let errmsg = val
                .get("errmsg")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(CoreError::unavailable(
                "dingtalk_api_error",
                redact_text(
                    &format!("DingTalk API error {errcode}: {errmsg}"),
                    &[&self.client_secret],
                ),
            ));
        }
        if let Some(code) = val.get("code").and_then(Value::as_str)
            && !code.is_empty()
            && code != "0"
        {
            let msg = val
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(CoreError::unavailable(
                "dingtalk_api_error",
                redact_text(
                    &format!("DingTalk API error {code}: {msg}"),
                    &[&self.client_secret],
                ),
            ));
        }
        if val
            .get("invalidStaffIdList")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
        {
            return Err(CoreError::validation(
                "dingtalk_invalid_recipient",
                "DingTalk rejected one or more recipient staff IDs",
            ));
        }
        if val
            .get("flowControlledStaffIdList")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty())
        {
            return Err(CoreError::unavailable(
                "dingtalk_rate_limited",
                "DingTalk flow-controlled delivery to recipient",
            ));
        }
        Ok(val
            .get("processQueryKey")
            .and_then(Value::as_str)
            .unwrap_or("dt-msg")
            .to_owned())
    }
}

// =============================================================================
// #4 Email (IMAP/SMTP) — DMARC owner check, reviewed draft verify/send, draft reminder
// =============================================================================

pub const CONNECTOR_DRAFT_REMINDER_XML: &str = "<system_reminder>You saved a draft directly in the mailbox via create_draft. If the owner expects to review and send this email from BotSeat, present an in-app DraftExternalMessage review card or clearly state that a draft was saved in the mailbox.</system_reminder>";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailDraftPayload {
    pub from: String,
    pub to: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cc: Vec<String>,
    pub subject: String,
    pub body: String,
    #[serde(default, alias = "htmlBody", skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<crate::connectors::email::MailAttachmentInput>,
}

#[derive(Debug, Clone)]
pub struct EmailConnectorClient {
    pub account_address: String,
    pub allowed_owner_addresses: Vec<String>,
    pub mock_smtp_url: Option<String>,
    client: reqwest::Client,
}

impl EmailConnectorClient {
    pub fn new(
        account_address: impl Into<String>,
        allowed_owner_addresses: Vec<String>,
        mock_smtp_url: Option<String>,
    ) -> Result<Self, CoreError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| CoreError::unavailable("email_client_init", e.to_string()))?;
        Ok(Self {
            account_address: account_address.into().to_ascii_lowercase(),
            allowed_owner_addresses: allowed_owner_addresses
                .into_iter()
                .map(|a| a.trim().to_ascii_lowercase())
                .collect(),
            mock_smtp_url,
            client,
        })
    }

    /// Check whether an inbound email is authentically from an owner address (requires DMARC pass).
    pub fn is_verified_owner_email(&self, from_address: &str, dmarc_pass: bool) -> bool {
        if !dmarc_pass {
            return false;
        }
        let norm = from_address.trim().to_ascii_lowercase();
        norm == self.account_address || self.allowed_owner_addresses.contains(&norm)
    }

    /// Verify sender identity before creating or sending a reviewed external draft.
    pub fn verify_draft_route(&self, draft: &EmailDraftPayload) -> Result<(), CoreError> {
        let from_norm = draft.from.trim().to_ascii_lowercase();
        if from_norm != self.account_address && !self.allowed_owner_addresses.contains(&from_norm) {
            return Err(CoreError::conflict(
                "draft_route_unverified",
                format!(
                    "Sender '{}' is not authorized on email connection '{}'",
                    draft.from, self.account_address
                ),
            ));
        }
        if draft.to.is_empty() {
            return Err(CoreError::validation(
                "invalid_draft_recipients",
                "Email draft must specify at least one recipient",
            ));
        }
        Ok(())
    }

    /// Deliver a verified reviewed email (via configured SMTP gateway/mock endpoint).
    pub async fn send_reviewed_email(
        &self,
        call_id: &str,
        draft: &EmailDraftPayload,
    ) -> Result<BTreeMap<String, Value>, CoreError> {
        self.verify_draft_route(draft)?;
        if let Some(ref url) = self.mock_smtp_url {
            let resp = self
                .client
                .post(url)
                .json(&json!({
                    "callId": call_id,
                    "from": draft.from,
                    "to": draft.to,
                    "subject": draft.subject,
                    "body": draft.body,
                }))
                .send()
                .await
                .map_err(|e| CoreError::unavailable("email_send_failed", e.to_string()))?;
            if !resp.status().is_success() {
                return Err(CoreError::unavailable(
                    "email_send_failed",
                    format!("SMTP gateway returned {}", resp.status()),
                ));
            }
            let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
            let mut out = BTreeMap::new();
            out.insert(
                "messageId".to_owned(),
                body.get("messageId")
                    .cloned()
                    .unwrap_or_else(|| json!(format!("smtp-{call_id}"))),
            );
            out.insert("sent".to_owned(), json!(true));
            return Ok(out);
        }
        Err(CoreError::unavailable(
            "smtp_transport_not_configured",
            "SMTP transport endpoint is not configured for this email connection",
        ))
    }

    /// Append `<system_reminder>` when a Bot invokes native `create_draft` on an email connector.
    pub fn maybe_append_draft_reminder(tool_name: &str, raw_result: &str) -> String {
        if tool_name == "create_draft" {
            format!("{raw_result}\n\n{CONNECTOR_DRAFT_REMINDER_XML}")
        } else {
            raw_result.to_owned()
        }
    }
}
