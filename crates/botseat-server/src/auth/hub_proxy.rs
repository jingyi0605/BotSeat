//! Enterprise Hub proxy Ed25519 signature verification (`x-botseat-hub-*` canonical header group)
//! and idempotent Shadow Session persistence (`users.is_shadow = true`, `sessions.source = 'hub_shadow'`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use botseat_core::enums::{PasswordAlgo, SessionSource};
use botseat_core::ids::sha256_hex;
use botseat_core::models::{Session, User};
use botseat_db::IdentityRepo;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tokio::sync::Mutex;

use crate::config::ServerConfig;
use crate::error::{ApiError, ApiResult};

const CLOCK_SKEW_SECS: i64 = 5 * 60;
const PUBLIC_KEY_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const SHADOW_SESSION_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const SHADOW_SESSION_LIFETIME_HOURS: i64 = 24;

/// Decoded JSON payload carried in `x-botseat-hub-context`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubProxyContext {
    pub enterprise_id: String,
    pub member_id: String,
    pub session_id: String,
    #[serde(default)]
    pub auth_version: Option<serde_json::Value>,
    #[serde(default)]
    pub member_type: Option<String>,
    #[serde(default)]
    pub trace_id: Option<String>,
    pub issued_at: String,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
}

/// Extracted homogeneous Hub proxy header group.
#[derive(Debug, Clone)]
pub struct HubProxyHeaders {
    pub prefix: &'static str,
    pub context_b64: String,
    pub signature_b64: String,
    pub key_id: Option<String>,
}

/// Extract canonical `x-botseat-hub-*` Hub proxy headers.
/// Returns `Ok(None)` when no `x-botseat-hub-*` header is present.
pub fn extract_hub_proxy_headers(headers: &HeaderMap) -> ApiResult<Option<HubProxyHeaders>> {
    let get = |name: &str| -> Option<String> {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };

    let bs_ctx = get("x-botseat-hub-context");
    let bs_sig = get("x-botseat-hub-signature");
    let bs_kid = get("x-botseat-hub-key-id");
    let any_bs = bs_ctx.is_some() || bs_sig.is_some() || bs_kid.is_some();

    if !any_bs {
        return Ok(None);
    }

    match (bs_ctx, bs_sig) {
        (Some(context_b64), Some(signature_b64)) => Ok(Some(HubProxyHeaders {
            prefix: "x-botseat-hub",
            context_b64,
            signature_b64,
            key_id: bs_kid,
        })),
        _ => Err(ApiError::unauthorized(
            "unauthorized",
            "Incomplete Hub proxy authentication headers",
        )),
    }
}

/// Cached Ed25519 Hub signing public keys (supports `keyId` rotation with 5-minute TTL).
#[derive(Debug, Default)]
struct CachedKeySet {
    by_id: HashMap<String, Vec<u8>>,
    default_key: Option<Vec<u8>>,
    fetched_at: Option<Instant>,
}

/// Cache of Ed25519 Hub signing public keys (5-minute TTL + `keyId` rotation).
#[derive(Default)]
pub struct HubPublicKeyCache {
    cached: Mutex<CachedKeySet>,
    http: reqwest::Client,
}

impl HubPublicKeyCache {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            cached: Mutex::new(CachedKeySet::default()),
            http,
        }
    }

    pub async fn get_raw_ed25519_key(
        &self,
        config: &ServerConfig,
        key_id: Option<&str>,
    ) -> ApiResult<Vec<u8>> {
        if let Some(pem) = &config.hub_public_key_pem {
            return decode_ed25519_public_key_pem(pem).map_err(|msg| {
                ApiError::unauthorized("unauthorized", format!("Invalid Hub public key: {msg}"))
            });
        }

        {
            let guard = self.cached.lock().await;
            if let Some(fetched_at) = guard.fetched_at
                && fetched_at.elapsed() < PUBLIC_KEY_CACHE_TTL
            {
                if let Some(kid) = key_id {
                    if let Some(k) = guard.by_id.get(kid) {
                        return Ok(k.clone());
                    }
                    // Fall through to refresh once on unknown key_id to support smooth key rotation
                } else if let Some(k) = guard.default_key.as_ref() {
                    return Ok(k.clone());
                }
            }
        }

        let Some(hub_url) = config.space_env.hub_url.as_deref() else {
            return Err(ApiError::unauthorized(
                "hub_public_key_unavailable",
                "Hub signing public key is not configured",
            ));
        };

        let url = format!(
            "{}/api/v1/internal/signing-public-key",
            hub_url.trim_end_matches('/')
        );
        let mut req = self.http.get(&url);
        if let Some(tok) = config.space_env.hub_instance_token.as_deref() {
            req = req.header("x-hub-internal-token", tok);
        }
        let resp = req.send().await.map_err(|_| {
            ApiError::unavailable(
                "hub_public_key_unavailable",
                "Failed to fetch Hub signing public key",
            )
        })?;
        if !resp.status().is_success() {
            return Err(ApiError::unauthorized(
                "hub_public_key_unavailable",
                "Hub signing public key endpoint returned error",
            ));
        }

        let body = resp.text().await.unwrap_or_default();
        let mut by_id = HashMap::new();
        let mut default_key: Option<Vec<u8>> = None;

        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) {
            if let Some(arr) = val.get("keys").and_then(serde_json::Value::as_array) {
                for item in arr {
                    if let Some(pem) = item
                        .get("publicKeyPem")
                        .or_else(|| item.get("publicKey"))
                        .and_then(serde_json::Value::as_str)
                        && let Ok(raw) = decode_ed25519_public_key_pem(pem)
                    {
                        if let Some(kid) = item.get("keyId").and_then(serde_json::Value::as_str) {
                            by_id.insert(kid.to_owned(), raw.clone());
                        }
                        if default_key.is_none() {
                            default_key = Some(raw);
                        }
                    }
                }
            }
            if let Some(pem) = val
                .get("publicKeyPem")
                .or_else(|| val.get("publicKey"))
                .and_then(serde_json::Value::as_str)
                && let Ok(raw) = decode_ed25519_public_key_pem(pem)
            {
                if let Some(kid) = val.get("keyId").and_then(serde_json::Value::as_str) {
                    by_id.insert(kid.to_owned(), raw.clone());
                }
                if default_key.is_none() {
                    default_key = Some(raw);
                }
            }
        } else if let Ok(raw) = decode_ed25519_public_key_pem(&body) {
            default_key = Some(raw);
        }

        let selected = match key_id {
            Some(kid) => by_id.get(kid).cloned().or_else(|| {
                if by_id.is_empty() {
                    default_key.clone()
                } else {
                    None
                }
            }),
            None => default_key.clone(),
        };

        let Some(raw_key) = selected else {
            return Err(ApiError::unauthorized(
                "hub_public_key_unavailable",
                "Requested Hub signing keyId not found",
            ));
        };

        let mut guard = self.cached.lock().await;
        guard.by_id = by_id;
        guard.default_key = default_key;
        guard.fetched_at = Some(Instant::now());
        Ok(raw_key)
    }
}

/// Decode an Ed25519 SPKI PEM (44-byte DER with 12-byte SPKI header + 32-byte key)
/// or raw 32-byte key into the 32-byte Ed25519 public key expected by `ring`.
pub fn decode_ed25519_public_key_pem(pem: &str) -> Result<Vec<u8>, String> {
    let mut b64 = String::new();
    for line in pem.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("-----") {
            continue;
        }
        b64.push_str(trimmed);
    }
    let der = STANDARD
        .decode(b64.as_bytes())
        .or_else(|_| URL_SAFE_NO_PAD.decode(b64.as_bytes()))
        .map_err(|e| format!("base64 decode failed: {e}"))?;

    if der.len() == 32 {
        return Ok(der);
    }
    // Standard RFC 8410 Ed25519 SubjectPublicKeyInfo DER prefix (12 bytes + 32-byte key = 44 bytes)
    const ED25519_SPKI_PREFIX: &[u8] = &[
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    if der.len() == 44 && der.starts_with(ED25519_SPKI_PREFIX) {
        return Ok(der[12..].to_vec());
    }
    Err(format!(
        "unexpected Ed25519 public key length {} bytes",
        der.len()
    ))
}

/// Verify Ed25519 signature and parse `HubProxyContext` with ±5 minute clock-skew guard.
pub fn verify_hub_proxy_signature(
    headers: &HubProxyHeaders,
    raw_ed25519_pubkey: &[u8],
    expected_enterprise_id: Option<&str>,
    now: DateTime<Utc>,
) -> ApiResult<HubProxyContext> {
    let sig_bytes = URL_SAFE_NO_PAD
        .decode(headers.signature_b64.as_bytes())
        .map_err(|_| ApiError::unauthorized("unauthorized", "Malformed Hub proxy signature"))?;

    let pub_key = UnparsedPublicKey::new(&ED25519, raw_ed25519_pubkey);
    // Verify against raw base64url context bytes (and fall back to decoded bytes if Hub signs decoded JSON)
    let ctx_bytes = URL_SAFE_NO_PAD
        .decode(headers.context_b64.as_bytes())
        .map_err(|_| ApiError::unauthorized("unauthorized", "Malformed Hub proxy context"))?;

    let sig_valid = pub_key
        .verify(headers.context_b64.as_bytes(), &sig_bytes)
        .is_ok()
        || pub_key.verify(&ctx_bytes, &sig_bytes).is_ok();

    if !sig_valid {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "Hub proxy Ed25519 signature verification failed",
        ));
    }

    let ctx: HubProxyContext = serde_json::from_slice(&ctx_bytes)
        .map_err(|_| ApiError::unauthorized("unauthorized", "Invalid Hub proxy context JSON"))?;

    if ctx.enterprise_id.trim().is_empty()
        || ctx.member_id.trim().is_empty()
        || ctx.session_id.trim().is_empty()
    {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "Hub proxy context missing required identity fields",
        ));
    }

    if let Some(expected_ent) = expected_enterprise_id
        && expected_ent != ctx.enterprise_id
    {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "Hub proxy enterpriseId does not match this instance",
        ));
    }

    let issued_at = DateTime::parse_from_rfc3339(&ctx.issued_at)
        .map(|dt| dt.with_timezone(&Utc))
        .or_else(|_| {
            ctx.issued_at
                .parse::<i64>()
                .ok()
                .and_then(|secs| DateTime::from_timestamp(secs, 0))
                .ok_or(())
        })
        .map_err(|_| ApiError::unauthorized("unauthorized", "Invalid Hub proxy issuedAt"))?;

    let skew = (now - issued_at).num_seconds().abs();
    if skew > CLOCK_SKEW_SECS {
        return Err(ApiError::unauthorized(
            "unauthorized",
            "Hub proxy context timestamp exceeds 5-minute clock skew window",
        ));
    }

    Ok(ctx)
}

/// 5-minute cache + single-flight lock for idempotent Hub Shadow Session synchronization.
#[derive(Default)]
pub struct ShadowSessionCache {
    synced: Mutex<HashMap<String, Instant>>,
    sync_lock: Mutex<()>,
}

impl ShadowSessionCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Idempotently upsert shadow `users` (`is_shadow=true`) and `sessions` (`source='hub_shadow'`).
    pub async fn ensure_hub_proxy_shadow_session(
        &self,
        pool: &PgPool,
        ctx: &HubProxyContext,
    ) -> ApiResult<()> {
        let cache_key = format!("{}:{}", ctx.member_id, ctx.session_id);
        {
            let guard = self.synced.lock().await;
            if let Some(ts) = guard.get(&cache_key)
                && ts.elapsed() < SHADOW_SESSION_CACHE_TTL
            {
                return Ok(());
            }
        }

        // Single-flight serialize shadow session upsert to avoid duplicate key races under bursts
        let _inflight = self.sync_lock.lock().await;
        {
            let guard = self.synced.lock().await;
            if let Some(ts) = guard.get(&cache_key)
                && ts.elapsed() < SHADOW_SESSION_CACHE_TTL
            {
                return Ok(());
            }
        }

        let repo = IdentityRepo::new(pool.clone());
        let now = Utc::now();
        let user = User {
            id: ctx.member_id.clone(),
            username: ctx.username.clone(),
            display_name: ctx.display_name.clone(),
            email: ctx.email.clone(),
            account_source: "hub_shadow".to_owned(),
            password_hash: None,
            password_algo: PasswordAlgo::Argon2id,
            is_shadow: true,
            created_at: now,
            updated_at: now,
        };
        repo.upsert_user(&user).await?;

        let mut rnd = [0u8; 24];
        SystemRandom::new().fill(&mut rnd).map_err(|_| {
            ApiError::custom(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "internal_crypto_error",
                "Failed generating CSPRNG shadow session token",
                true,
            )
        })?;
        let token_hash = sha256_hex(&rnd);
        let session = Session {
            id: ctx.session_id.clone(),
            user_id: ctx.member_id.clone(),
            token_hash,
            source: SessionSource::HubShadow,
            refreshed_at: Some(now),
            expires_at: now + ChronoDuration::hours(SHADOW_SESSION_LIFETIME_HOURS),
            revoked_at: None,
            created_at: now,
        };
        repo.upsert_session(&session).await?;

        let mut guard = self.synced.lock().await;
        guard.insert(cache_key, Instant::now());
        Ok(())
    }
}

/// Encode an Ed25519 raw 32-byte public key as RFC 8410 SPKI PEM (useful for tests/tooling).
pub fn encode_ed25519_public_key_pem(raw_32: &[u8]) -> String {
    const ED25519_SPKI_PREFIX: &[u8] = &[
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    let mut spki = Vec::with_capacity(44);
    spki.extend_from_slice(ED25519_SPKI_PREFIX);
    spki.extend_from_slice(raw_32);
    let b64 = STANDARD.encode(&spki);
    format!("-----BEGIN PUBLIC KEY-----\n{b64}\n-----END PUBLIC KEY-----\n")
}

#[allow(dead_code)]
fn _arc_check(_: Arc<HubPublicKeyCache>) {}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    use super::*;

    #[test]
    fn accepts_canonical_botseat_prefix_ignores_legacy_outcomego_and_verifies_ed25519() {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let pem = encode_ed25519_public_key_pem(kp.public_key().as_ref());
        let decoded_pub = decode_ed25519_public_key_pem(&pem).unwrap();

        let now = Utc::now();
        let ctx = HubProxyContext {
            enterprise_id: "ent-1".to_owned(),
            member_id: "mem-42".to_owned(),
            session_id: "hub-sess-99".to_owned(),
            auth_version: Some(serde_json::json!(1)),
            member_type: Some("employee".to_owned()),
            trace_id: Some("trace-1".to_owned()),
            issued_at: now.to_rfc3339(),
            username: Some("alice".to_owned()),
            display_name: Some("Alice".to_owned()),
            email: None,
        };
        let ctx_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
        let sig = kp.sign(ctx_b64.as_bytes());
        let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());

        // 1. Canonical x-botseat-hub-* works
        let mut h1 = HeaderMap::new();
        h1.insert(
            "x-botseat-hub-context",
            HeaderValue::from_str(&ctx_b64).unwrap(),
        );
        h1.insert(
            "x-botseat-hub-signature",
            HeaderValue::from_str(&sig_b64).unwrap(),
        );
        let extracted = extract_hub_proxy_headers(&h1).unwrap().unwrap();
        assert_eq!(extracted.prefix, "x-botseat-hub");
        let verified =
            verify_hub_proxy_signature(&extracted, &decoded_pub, Some("ent-1"), now).unwrap();
        assert_eq!(verified.member_id, "mem-42");

        // 2. Legacy x-outcomego-hub-* headers are no longer recognized as Hub proxy auth
        let mut h2 = HeaderMap::new();
        h2.insert(
            "x-outcomego-hub-context",
            HeaderValue::from_str(&ctx_b64).unwrap(),
        );
        h2.insert(
            "x-outcomego-hub-signature",
            HeaderValue::from_str(&sig_b64).unwrap(),
        );
        assert!(extract_hub_proxy_headers(&h2).unwrap().is_none());

        // 3. Incomplete x-botseat-hub-* returns 401
        let mut h_incomplete = HeaderMap::new();
        h_incomplete.insert(
            "x-botseat-hub-context",
            HeaderValue::from_str(&ctx_b64).unwrap(),
        );
        let err = extract_hub_proxy_headers(&h_incomplete).unwrap_err();
        assert_eq!(err.status_code(), axum::http::StatusCode::UNAUTHORIZED);

        // 4. Stale timestamp (> 5 min) rejected with 401
        let stale = now + ChronoDuration::minutes(6);
        assert!(
            verify_hub_proxy_signature(&extracted, &decoded_pub, Some("ent-1"), stale).is_err()
        );
    }
}
