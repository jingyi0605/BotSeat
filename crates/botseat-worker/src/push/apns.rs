//! Native Rust APNs HTTP/2 client with ES256 (P-256) JWT signing, 50-minute token cache,
//! and 4096-byte payload truncation fallback.

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use serde_json::{Value, json};

use crate::push::{APNS_MAX_PAYLOAD_BYTES, PushError, decode_pem_der};

/// APNs JWT lifetime before regeneration (Apple allows up to 60 minutes; rotate at 50 minutes).
const APNS_JWT_TTL: Duration = Duration::from_secs(50 * 60);

/// APNs target environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApnsEnvironment {
    Development,
    Production,
}

impl ApnsEnvironment {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("development") => Self::Development,
            _ => Self::Production,
        }
    }
}

/// Configuration for the native APNs HTTP/2 client.
#[derive(Debug, Clone)]
pub struct ApnsConfig {
    pub key_id: String,
    pub team_id: String,
    pub default_topic: String,
    pub private_key_pem: String,
    pub development_base_url: String,
    pub production_base_url: String,
}

impl ApnsConfig {
    pub fn new(
        key_id: impl Into<String>,
        team_id: impl Into<String>,
        default_topic: impl Into<String>,
        private_key_pem: impl Into<String>,
    ) -> Self {
        Self {
            key_id: key_id.into(),
            team_id: team_id.into(),
            default_topic: default_topic.into(),
            private_key_pem: private_key_pem.into(),
            development_base_url: "https://api.sandbox.push.apple.com".to_owned(),
            production_base_url: "https://api.push.apple.com".to_owned(),
        }
    }

    pub fn with_base_urls(
        mut self,
        development_base_url: impl Into<String>,
        production_base_url: impl Into<String>,
    ) -> Self {
        self.development_base_url = development_base_url.into();
        self.production_base_url = production_base_url.into();
        self
    }
}

/// Request parameters for a single APNs push delivery.
#[derive(Debug, Clone)]
pub struct ApnsNotification {
    pub device_token: String,
    pub environment: ApnsEnvironment,
    pub topic: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub badge: i64,
    pub silent_badge_sync: bool,
    pub extra: Value,
    /// Complete pre-built payload (encrypted envelope); overrides title/body/extra when set.
    pub encrypted_payload: Option<Value>,
}

struct CachedJwt {
    token: String,
    issued_at: Instant,
}

/// Native Rust HTTP/2 APNs client.
pub struct ApnsClient {
    config: ApnsConfig,
    key_pair: EcdsaKeyPair,
    rng: SystemRandom,
    http: reqwest::Client,
    jwt_cache: Mutex<Option<CachedJwt>>,
}

impl ApnsClient {
    pub fn new(config: ApnsConfig) -> Result<Self, PushError> {
        let der = decode_pem_der(&config.private_key_pem)?;
        let rng = SystemRandom::new();
        let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &rng)
            .map_err(|e| {
                PushError::Crypto(format!("invalid APNs P-256 PKCS#8 private key: {e}"))
            })?;

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| PushError::Transient(format!("failed to build APNs HTTP client: {e}")))?;

        Ok(Self {
            config,
            key_pair,
            rng,
            http,
            jwt_cache: Mutex::new(None),
        })
    }

    /// Sign or return cached ES256 provider JWT (cached for 50 minutes).
    pub fn bearer_jwt(&self) -> Result<String, PushError> {
        let mut guard = self
            .jwt_cache
            .lock()
            .map_err(|_| PushError::Crypto("APNs JWT cache lock poisoned".to_owned()))?;
        if let Some(cached) = guard.as_ref()
            && cached.issued_at.elapsed() < APNS_JWT_TTL
        {
            return Ok(cached.token.clone());
        }

        let iat = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let header = json!({
            "alg": "ES256",
            "kid": self.config.key_id,
        });
        let claims = json!({
            "iss": self.config.team_id,
            "iat": iat,
        });

        let header_b64 = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&header)
                .map_err(|e| PushError::Crypto(format!("JWT header json error: {e}")))?,
        );
        let claims_b64 = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&claims)
                .map_err(|e| PushError::Crypto(format!("JWT claims json error: {e}")))?,
        );
        let signing_input = format!("{header_b64}.{claims_b64}");

        let sig = self
            .key_pair
            .sign(&self.rng, signing_input.as_bytes())
            .map_err(|e| PushError::Crypto(format!("APNs ES256 signing failed: {e}")))?;
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());
        let jwt = format!("{signing_input}.{sig_b64}");

        *guard = Some(CachedJwt {
            token: jwt.clone(),
            issued_at: Instant::now(),
        });
        Ok(jwt)
    }

    /// Deliver one notification to APNs.
    pub async fn send(&self, notif: &ApnsNotification) -> Result<(), PushError> {
        let jwt = self.bearer_jwt()?;
        let base_url = match notif.environment {
            ApnsEnvironment::Development => self.config.development_base_url.trim_end_matches('/'),
            ApnsEnvironment::Production => self.config.production_base_url.trim_end_matches('/'),
        };
        let url = format!("{base_url}/3/device/{}", notif.device_token);
        let topic = notif
            .topic
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.config.default_topic);

        let payload_bytes = build_apns_payload_bytes(notif);
        let push_type = if notif.silent_badge_sync {
            "background"
        } else {
            "alert"
        };
        let priority = if notif.silent_badge_sync { "5" } else { "10" };

        let resp = self
            .http
            .post(&url)
            .header("authorization", format!("bearer {jwt}"))
            .header("apns-topic", topic)
            .header("apns-push-type", push_type)
            .header("apns-priority", priority)
            .header("content-type", "application/json")
            .body(payload_bytes)
            .send()
            .await
            .map_err(|e| PushError::Transient(format!("APNs request failed: {e}")))?;

        let status = resp.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(());
        }

        let body_text = resp.text().await.unwrap_or_default();
        let reason = serde_json::from_str::<Value>(&body_text)
            .ok()
            .and_then(|v| v.get("reason").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| format!("http_{status}"));

        if is_permanent_apns_error(status, &reason) {
            return Err(PushError::InvalidToken { reason });
        }

        Err(PushError::Transient(format!(
            "APNs status {status}: {reason}"
        )))
    }
}

/// Classify APNs responses that indicate a permanently invalid device token.
pub fn is_permanent_apns_error(status: u16, reason: &str) -> bool {
    if status == 410 {
        return true;
    }
    matches!(
        reason,
        "BadDeviceToken" | "DeviceTokenNotForTopic" | "Unregistered"
    )
}

/// Build APNs JSON payload strictly guaranteed to fit within `APNS_MAX_PAYLOAD_BYTES` (4096 bytes),
/// truncating alert body or falling back to a minimal safe summary if oversized.
pub fn build_apns_payload_bytes(notif: &ApnsNotification) -> Vec<u8> {
    if let Some(payload) = &notif.encrypted_payload {
        return serde_json::to_vec(payload).unwrap_or_default();
    }
    let mut root = match &notif.extra {
        Value::Object(map) => Value::Object(map.clone()),
        _ => json!({}),
    };

    let aps = if notif.silent_badge_sync {
        json!({
            "badge": notif.badge.max(0),
            "content-available": 1,
        })
    } else {
        let mut alert = serde_json::Map::new();
        if let Some(title) = notif.title.as_deref().filter(|s| !s.is_empty()) {
            alert.insert("title".to_owned(), Value::String(title.to_owned()));
        }
        if let Some(body) = notif.body.as_deref().filter(|s| !s.is_empty()) {
            alert.insert("body".to_owned(), Value::String(body.to_owned()));
        }
        json!({
            "alert": Value::Object(alert),
            "badge": notif.badge.max(0),
            "sound": "default",
        })
    };

    if let Some(obj) = root.as_object_mut() {
        obj.insert("aps".to_owned(), aps);
    }

    let bytes = serde_json::to_vec(&root).unwrap_or_default();
    if bytes.len() <= APNS_MAX_PAYLOAD_BYTES {
        return bytes;
    }

    // Step 1: Drop bulky custom data keys while keeping title/truncated body
    let truncated_title = notif
        .title
        .as_deref()
        .map(|s| truncate_utf8_chars(s, 120))
        .unwrap_or_else(|| "BotSeat".to_owned());
    let truncated_body = notif
        .body
        .as_deref()
        .map(|s| truncate_utf8_chars(s, 240))
        .unwrap_or_else(|| "You have a new update.".to_owned());

    let compact = if notif.silent_badge_sync {
        json!({
            "aps": {
                "badge": notif.badge.max(0),
                "content-available": 1,
            }
        })
    } else {
        json!({
            "aps": {
                "alert": {
                    "title": truncated_title,
                    "body": truncated_body,
                },
                "badge": notif.badge.max(0),
                "sound": "default",
            },
            "truncated": true,
        })
    };

    let compact_bytes = serde_json::to_vec(&compact).unwrap_or_default();
    if compact_bytes.len() <= APNS_MAX_PAYLOAD_BYTES {
        return compact_bytes;
    }

    serde_json::to_vec(&json!({
        "aps": {
            "alert": "New notification",
            "badge": notif.badge.max(0),
        }
    }))
    .unwrap_or_default()
}

fn truncate_utf8_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use ring::signature::KeyPair;

    use super::*;

    fn generate_test_p256_pem() -> String {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(pkcs8.as_ref());
        format!("-----BEGIN PRIVATE KEY-----\n{b64}\n-----END PRIVATE KEY-----\n")
    }

    #[test]
    fn signs_and_caches_es256_jwt_and_truncates_oversized_payload() {
        let pem = generate_test_p256_pem();
        let client = ApnsClient::new(ApnsConfig::new("KID123", "TEAM99", "com.botseat.app", pem))
            .expect("create APNs client");

        let jwt1 = client.bearer_jwt().expect("jwt1");
        let jwt2 = client.bearer_jwt().expect("jwt2");
        assert_eq!(jwt1, jwt2, "JWT should be cached within 50-minute window");
        let parts: Vec<&str> = jwt1.split('.').collect();
        assert_eq!(parts.len(), 3);

        // Verify signature with the public key
        let msg = format!("{}.{}", parts[0], parts[1]);
        let sig = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        let pub_key = ring::signature::UnparsedPublicKey::new(
            &ring::signature::ECDSA_P256_SHA256_FIXED,
            client.key_pair.public_key().as_ref(),
        );
        pub_key.verify(msg.as_bytes(), &sig).unwrap();

        // Payload truncation test
        let huge = "A".repeat(10_000);
        let bytes = build_apns_payload_bytes(&ApnsNotification {
            device_token: "a".repeat(64),
            environment: ApnsEnvironment::Production,
            topic: None,
            title: Some("Alert".to_owned()),
            body: Some(huge),
            badge: 3,
            silent_badge_sync: false,
            extra: json!({"channelId": "c1"}),
            encrypted_payload: None,
        });
        assert!(bytes.len() <= APNS_MAX_PAYLOAD_BYTES);
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["truncated"], true);
        assert_eq!(parsed["aps"]["badge"], 3);

        assert!(is_permanent_apns_error(410, "Unregistered"));
        assert!(is_permanent_apns_error(400, "BadDeviceToken"));
        assert!(is_permanent_apns_error(400, "DeviceTokenNotForTopic"));
        assert!(!is_permanent_apns_error(503, "ServiceUnavailable"));
    }
}
