//! Native Rust FCM HTTP v1 client with RS256 OAuth2 service-account JWT assertion and token caching.

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::push::{PushError, decode_pem_der};

const FCM_SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";

/// Configuration for the native FCM HTTP v1 client.
#[derive(Debug, Clone)]
pub struct FcmConfig {
    pub project_id: String,
    pub client_email: String,
    pub private_key_pem: String,
    pub token_uri: String,
    pub api_base_url: String,
}

impl FcmConfig {
    pub fn new(
        project_id: impl Into<String>,
        client_email: impl Into<String>,
        private_key_pem: impl Into<String>,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            client_email: client_email.into(),
            private_key_pem: private_key_pem.into(),
            token_uri: "https://oauth2.googleapis.com/token".to_owned(),
            api_base_url: "https://fcm.googleapis.com".to_owned(),
        }
    }

    pub fn with_endpoints(
        mut self,
        token_uri: impl Into<String>,
        api_base_url: impl Into<String>,
    ) -> Self {
        self.token_uri = token_uri.into();
        self.api_base_url = api_base_url.into();
        self
    }
}

/// Request parameters for a single FCM v1 push delivery.
#[derive(Debug, Clone)]
pub struct FcmNotification {
    pub device_token: String,
    pub title: Option<String>,
    pub body: Option<String>,
    pub badge: i64,
    pub silent_badge_sync: bool,
    pub data: Value,
    /// Encrypted envelope data map; when set the message is data-only and high priority.
    pub encrypted_data: Option<std::collections::BTreeMap<String, String>>,
}

struct CachedAccessToken {
    access_token: String,
    expires_at: Instant,
}

#[derive(Debug, Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    #[serde(default = "default_expires_in")]
    expires_in: u64,
}

fn default_expires_in() -> u64 {
    3600
}

/// Native Rust FCM HTTP v1 client using `ring` RS256 (PKCS#1 v1.5 SHA-256).
pub struct FcmClient {
    config: FcmConfig,
    key_pair: RsaKeyPair,
    rng: SystemRandom,
    http: reqwest::Client,
    token_cache: Mutex<Option<CachedAccessToken>>,
}

impl FcmClient {
    pub fn new(config: FcmConfig) -> Result<Self, PushError> {
        let der = decode_pem_der(&config.private_key_pem)?;
        let key_pair = RsaKeyPair::from_pkcs8(&der)
            .or_else(|_| RsaKeyPair::from_der(&der))
            .map_err(|e| PushError::Crypto(format!("invalid FCM RSA private key: {e}")))?;

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| PushError::Transient(format!("failed to build FCM HTTP client: {e}")))?;

        Ok(Self {
            config,
            key_pair,
            rng: SystemRandom::new(),
            http,
            token_cache: Mutex::new(None),
        })
    }

    /// Construct a signed RS256 JWT assertion for Google OAuth2 token exchange.
    pub fn build_oauth_assertion(&self) -> Result<String, PushError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let header = json!({
            "alg": "RS256",
            "typ": "JWT",
        });
        let claims = json!({
            "iss": self.config.client_email,
            "scope": FCM_SCOPE,
            "aud": self.config.token_uri,
            "iat": now,
            "exp": now + 3600,
        });

        let header_b64 = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&header)
                .map_err(|e| PushError::Crypto(format!("FCM JWT header error: {e}")))?,
        );
        let claims_b64 = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&claims)
                .map_err(|e| PushError::Crypto(format!("FCM JWT claims error: {e}")))?,
        );
        let signing_input = format!("{header_b64}.{claims_b64}");

        let mut sig = vec![0u8; self.key_pair.public().modulus_len()];
        self.key_pair
            .sign(
                &RSA_PKCS1_SHA256,
                &self.rng,
                signing_input.as_bytes(),
                &mut sig,
            )
            .map_err(|e| PushError::Crypto(format!("FCM RS256 signing failed: {e}")))?;

        Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(&sig)))
    }

    async fn get_access_token(&self) -> Result<String, PushError> {
        {
            let guard = self
                .token_cache
                .lock()
                .map_err(|_| PushError::Crypto("FCM token cache lock poisoned".to_owned()))?;
            if let Some(cached) = guard.as_ref()
                && Instant::now() + Duration::from_secs(60) < cached.expires_at
            {
                return Ok(cached.access_token.clone());
            }
        }

        let assertion = self.build_oauth_assertion()?;
        let resp = self
            .http
            .post(&self.config.token_uri)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", assertion.as_str()),
            ])
            .send()
            .await
            .map_err(|e| PushError::Transient(format!("FCM OAuth2 request failed: {e}")))?;

        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let body = resp.text().await.unwrap_or_default();
            return Err(PushError::Transient(format!(
                "FCM OAuth2 token exchange failed ({status}): {body}"
            )));
        }

        let parsed: OAuthTokenResponse = resp
            .json()
            .await
            .map_err(|e| PushError::Transient(format!("invalid FCM OAuth2 response: {e}")))?;

        let expires_at = Instant::now() + Duration::from_secs(parsed.expires_in.max(120));
        if let Ok(mut guard) = self.token_cache.lock() {
            *guard = Some(CachedAccessToken {
                access_token: parsed.access_token.clone(),
                expires_at,
            });
        }
        Ok(parsed.access_token)
    }

    /// Send one FCM HTTP v1 push message.
    pub async fn send(&self, notif: &FcmNotification) -> Result<(), PushError> {
        let access_token = self.get_access_token().await?;
        let url = format!(
            "{}/v1/projects/{}/messages:send",
            self.config.api_base_url.trim_end_matches('/'),
            self.config.project_id
        );

        let payload = build_fcm_v1_payload(notif);
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&access_token)
            .json(&payload)
            .send()
            .await
            .map_err(|e| PushError::Transient(format!("FCM send failed: {e}")))?;

        let status = resp.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(());
        }

        let body_text = resp.text().await.unwrap_or_default();
        if is_permanent_fcm_error(status, &body_text) {
            return Err(PushError::InvalidToken {
                reason: "UNREGISTERED".to_owned(),
            });
        }

        Err(PushError::Transient(format!(
            "FCM status {status}: {body_text}"
        )))
    }
}

/// Build an FCM HTTP v1 `messages:send` JSON payload (converting all `data` entries to strings).
pub fn build_fcm_v1_payload(notif: &FcmNotification) -> Value {
    if let Some(data) = &notif.encrypted_data {
        return json!({
            "message": {
                "token": notif.device_token,
                "data": data,
                "android": { "priority": "HIGH", "ttl": "86400s" },
            }
        });
    }
    let mut data_map = serde_json::Map::new();
    data_map.insert(
        "badge".to_owned(),
        Value::String(notif.badge.max(0).to_string()),
    );
    data_map.insert(
        "silent".to_owned(),
        Value::String(if notif.silent_badge_sync {
            "true".to_owned()
        } else {
            "false".to_owned()
        }),
    );

    if let Some(obj) = notif.data.as_object() {
        for (k, v) in obj {
            let s = match v {
                Value::String(st) => st.clone(),
                other => other.to_string(),
            };
            data_map.insert(k.clone(), Value::String(s));
        }
    }

    let mut message = serde_json::Map::new();
    message.insert(
        "token".to_owned(),
        Value::String(notif.device_token.clone()),
    );
    message.insert("data".to_owned(), Value::Object(data_map));
    message.insert(
        "android".to_owned(),
        json!({
            "priority": if notif.silent_badge_sync { "NORMAL" } else { "HIGH" }
        }),
    );

    if !notif.silent_badge_sync {
        let mut notification = serde_json::Map::new();
        if let Some(title) = notif.title.as_deref().filter(|s| !s.is_empty()) {
            notification.insert("title".to_owned(), Value::String(title.to_owned()));
        }
        if let Some(body) = notif.body.as_deref().filter(|s| !s.is_empty()) {
            notification.insert("body".to_owned(), Value::String(body.to_owned()));
        }
        if !notification.is_empty() {
            message.insert("notification".to_owned(), Value::Object(notification));
        }
    }

    json!({ "message": Value::Object(message) })
}

/// Classify FCM responses that indicate a permanently invalid registration token.
pub fn is_permanent_fcm_error(status: u16, body: &str) -> bool {
    status == 404 || body.contains("UNREGISTERED")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_fcm_v1_payload_and_classifies_unregistered() {
        let payload = build_fcm_v1_payload(&FcmNotification {
            device_token: "CaseSensitiveFcmToken_AbC123".to_owned(),
            title: Some("Hello".to_owned()),
            body: Some("World".to_owned()),
            badge: 4,
            silent_badge_sync: false,
            data: json!({"channelId": "ch-1", "count": 2}),
            encrypted_data: None,
        });
        assert_eq!(payload["message"]["token"], "CaseSensitiveFcmToken_AbC123");
        assert_eq!(payload["message"]["notification"]["title"], "Hello");
        assert_eq!(payload["message"]["data"]["badge"], "4");
        assert_eq!(payload["message"]["data"]["count"], "2");
        assert_eq!(payload["message"]["android"]["priority"], "HIGH");

        let silent = build_fcm_v1_payload(&FcmNotification {
            device_token: "tok".to_owned(),
            title: Some("ignored".to_owned()),
            body: None,
            badge: 0,
            silent_badge_sync: true,
            data: json!({}),
            encrypted_data: None,
        });
        assert!(silent["message"].get("notification").is_none());
        assert_eq!(silent["message"]["android"]["priority"], "NORMAL");

        assert!(is_permanent_fcm_error(404, "{}"));
        assert!(is_permanent_fcm_error(
            400,
            r#"{"error":{"details":[{"errorCode":"UNREGISTERED"}]}}"#
        ));
        assert!(!is_permanent_fcm_error(500, "INTERNAL"));
    }
}
