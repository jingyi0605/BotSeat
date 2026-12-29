//! PKCE (S256), RFC 9449 DPoP (ECDSA P-256 JWK + proof JWT signing), real OAuth 2.0
//! authorization-code exchange & refresh-token rotation, and local subscription credential
//! import validation (`FP-062`).

use botseat_core::inference::provider_template_id;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const OAUTH_HTTP_TIMEOUT_SECS: u64 = 20;
const MAX_DPOP_NONCE_RETRIES: usize = 2;

/// PKCE verifier + S256 challenge pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
    pub method: String,
}

/// Generate a fresh RFC 7636 PKCE verifier and S256 challenge.
pub fn generate_pkce_pair() -> Result<PkcePair, String> {
    let mut raw = [0u8; 32];
    SystemRandom::new()
        .fill(&mut raw)
        .map_err(|_| "CSPRNG failure generating PKCE verifier".to_owned())?;
    let verifier = URL_SAFE_NO_PAD.encode(raw);
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    Ok(PkcePair {
        verifier,
        challenge,
        method: "S256".to_owned(),
    })
}

/// Five-element ECDSA P-256 JWK required by RFC 9449 DPoP (`google-ai-ultra`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpopJwk {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub y: String,
    pub d: String,
    /// Optional PKCS#8 DER base64url retained for fast signing with `ring`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pkcs8_b64: Option<String>,
}

impl DpopJwk {
    /// Validate that all 5 required ECDSA P-256 JWK elements are present and well-formed.
    pub fn validate(&self) -> Result<(), String> {
        if self.kty != "EC" {
            return Err(format!("dpopKey.kty must be 'EC', got '{}'", self.kty));
        }
        if self.crv != "P-256" {
            return Err(format!("dpopKey.crv must be 'P-256', got '{}'", self.crv));
        }
        for (field, val) in [("x", &self.x), ("y", &self.y), ("d", &self.d)] {
            if val.trim().is_empty() {
                return Err(format!("dpopKey.{field} must be non-empty"));
            }
            let decoded = URL_SAFE_NO_PAD
                .decode(val.as_bytes())
                .map_err(|_| format!("dpopKey.{field} is not valid base64url"))?;
            if decoded.len() != 32 {
                return Err(format!(
                    "dpopKey.{field} must decode to 32 bytes for P-256, got {}",
                    decoded.len()
                ));
            }
        }
        Ok(())
    }

    pub fn public_jwk_json(&self) -> Value {
        json!({
            "kty": self.kty,
            "crv": self.crv,
            "x": self.x,
            "y": self.y,
        })
    }
}

/// Generate a fresh ECDSA P-256 keypair suitable for RFC 9449 DPoP proofs.
pub fn generate_dpop_jwk() -> Result<DpopJwk, String> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
        .map_err(|_| "Failed to generate ECDSA P-256 keypair".to_owned())?;
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
        .map_err(|_| "Failed to parse generated PKCS#8 keypair".to_owned())?;

    let pub_bytes = kp.public_key().as_ref();
    // Uncompressed SEC1 P-256 point: 0x04 || x(32) || y(32)
    if pub_bytes.len() != 65 || pub_bytes[0] != 0x04 {
        return Err("Unexpected ECDSA P-256 public key encoding".to_owned());
    }
    let x = URL_SAFE_NO_PAD.encode(&pub_bytes[1..33]);
    let y = URL_SAFE_NO_PAD.encode(&pub_bytes[33..65]);

    let d_bytes = extract_p256_private_scalar(pkcs8.as_ref())
        .ok_or_else(|| "Failed to extract P-256 private scalar from PKCS#8".to_owned())?;
    let d = URL_SAFE_NO_PAD.encode(d_bytes);

    Ok(DpopJwk {
        kty: "EC".to_owned(),
        crv: "P-256".to_owned(),
        x,
        y,
        d,
        pkcs8_b64: Some(URL_SAFE_NO_PAD.encode(pkcs8.as_ref())),
    })
}

/// Sign an RFC 9449 DPoP proof JWT (`typ: "dpop+jwt"`, `alg: "ES256"`).
pub fn sign_dpop_proof(
    jwk: &DpopJwk,
    http_method: &str,
    http_uri: &str,
    access_token: Option<&str>,
    nonce: Option<&str>,
) -> Result<String, String> {
    jwk.validate()?;
    let rng = SystemRandom::new();
    let pkcs8_der = match &jwk.pkcs8_b64 {
        Some(b64) => URL_SAFE_NO_PAD
            .decode(b64.as_bytes())
            .map_err(|_| "Invalid pkcs8_b64 in DpopJwk".to_owned())?,
        None => build_p256_pkcs8_from_jwk(jwk)?,
    };

    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8_der, &rng)
        .map_err(|_| "Invalid ECDSA P-256 signing key".to_owned())?;

    let header = json!({
        "typ": "dpop+jwt",
        "alg": "ES256",
        "jwk": jwk.public_jwk_json(),
    });

    // Strip query & fragment per RFC 9449 §4.2
    let htu = http_uri
        .split(['?', '#'])
        .next()
        .unwrap_or(http_uri)
        .to_owned();

    let mut payload = serde_json::Map::new();
    payload.insert("jti".to_owned(), json!(Uuid::new_v4().to_string()));
    payload.insert("htm".to_owned(), json!(http_method.to_ascii_uppercase()));
    payload.insert("htu".to_owned(), json!(htu));
    payload.insert("iat".to_owned(), json!(Utc::now().timestamp()));
    if let Some(tok) = access_token {
        let ath = URL_SAFE_NO_PAD.encode(Sha256::digest(tok.as_bytes()));
        payload.insert("ath".to_owned(), json!(ath));
    }
    if let Some(n) = nonce.filter(|s| !s.trim().is_empty()) {
        payload.insert("nonce".to_owned(), json!(n));
    }

    let h_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).map_err(|e| e.to_string())?);
    let p_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).map_err(|e| e.to_string())?);
    let signing_input = format!("{h_b64}.{p_b64}");

    let sig = kp
        .sign(&rng, signing_input.as_bytes())
        .map_err(|_| "Failed to sign DPoP proof".to_owned())?;
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());
    Ok(format!("{signing_input}.{sig_b64}"))
}

/// OAuth 2.0 + PKCE + optional RFC 9449 DPoP configuration for a subscription provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthProviderConfig {
    pub provider_id: String,
    pub client_id: String,
    pub authorize_url: String,
    pub token_url: String,
    pub default_redirect_uri: String,
    pub scopes: String,
    pub use_dpop: bool,
    pub token_body_json: bool,
    pub required_scope: Option<String>,
    pub powered_by: Option<String>,
}

/// Resolve the real built-in OAuth configuration for supported subscription providers.
/// Rejects unknown providers cleanly (zero fake/placeholder endpoints).
pub fn default_oauth_provider_config(provider_id: &str) -> Result<OAuthProviderConfig, String> {
    match provider_template_id(provider_id) {
        "openai-codex" => Ok(OAuthProviderConfig {
            provider_id: "openai-codex".to_owned(),
            client_id: std::env::var("BOTSEAT_OPENAI_CODEX_OAUTH_CLIENT_ID")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "app_EMoamEEZ73f0CkXaXp7hrann".to_owned()),
            authorize_url: std::env::var("BOTSEAT_OPENAI_CODEX_OAUTH_AUTHORIZE_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "https://auth.openai.com/oauth/authorize".to_owned()),
            token_url: std::env::var("BOTSEAT_OPENAI_CODEX_OAUTH_TOKEN_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "https://auth.openai.com/oauth/token".to_owned()),
            default_redirect_uri: "http://localhost:1455/auth/callback".to_owned(),
            scopes: "openid profile email offline_access".to_owned(),
            use_dpop: false,
            token_body_json: false,
            required_scope: None,
            powered_by: None,
        }),
        "claude-code" => Ok(OAuthProviderConfig {
            provider_id: "claude-code".to_owned(),
            client_id: std::env::var("BOTSEAT_CLAUDE_CODE_OAUTH_CLIENT_ID")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "9d1c250a-e61b-44d9-88ed-5944d1962f5e".to_owned()),
            authorize_url: std::env::var("BOTSEAT_CLAUDE_CODE_OAUTH_AUTHORIZE_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "https://claude.ai/oauth/authorize".to_owned()),
            token_url: std::env::var("BOTSEAT_CLAUDE_CODE_OAUTH_TOKEN_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "https://platform.claude.com/v1/oauth/token".to_owned()),
            default_redirect_uri: "http://localhost:53692/callback".to_owned(),
            scopes: "org:create_api_key user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload".to_owned(),
            use_dpop: false,
            token_body_json: true,
            required_scope: None,
            powered_by: None,
        }),
        "google-ai-ultra" => Ok(OAuthProviderConfig {
            provider_id: "google-ai-ultra".to_owned(),
            client_id: std::env::var("BOTSEAT_GOOGLE_ULTRA_OAUTH_CLIENT_ID")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    "681255809395-oo8ft2oprdrnp9e3aqf6av3hmdib135j.apps.googleusercontent.com"
                        .to_owned()
                }),
            authorize_url: std::env::var("BOTSEAT_GOOGLE_ULTRA_OAUTH_AUTHORIZE_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "https://accounts.google.com/o/oauth2/v2/auth".to_owned()),
            token_url: std::env::var("BOTSEAT_GOOGLE_ULTRA_OAUTH_TOKEN_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "https://oauth2.googleapis.com/token".to_owned()),
            default_redirect_uri: "http://127.0.0.1:8085/oauth2callback".to_owned(),
            scopes: "openid email profile https://www.googleapis.com/auth/generative-language.peruserquota".to_owned(),
            use_dpop: true,
            token_body_json: false,
            required_scope: Some("peruserquota".to_owned()),
            powered_by: Some("pi".to_owned()),
        }),
        other => Err(format!(
            "Provider '{other}' does not support OAuth login (use api_key instead)"
        )),
    }
}

/// Build the real PKCE S256 OAuth 2.0 authorization URL with `client_id`, `redirect_uri`,
/// `scope`, `code_challenge`, `code_challenge_method=S256`, and `state`.
pub fn build_oauth_authorize_url(
    cfg: &OAuthProviderConfig,
    pkce: &PkcePair,
    state: &str,
    redirect_uri: &str,
) -> Result<String, String> {
    let mut url = url::Url::parse(&cfg.authorize_url)
        .map_err(|e| format!("Invalid OAuth authorize_url '{}': {e}", cfg.authorize_url))?;
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("response_type", "code");
        qp.append_pair("client_id", &cfg.client_id);
        qp.append_pair("redirect_uri", redirect_uri);
        qp.append_pair("scope", &cfg.scopes);
        qp.append_pair("code_challenge", &pkce.challenge);
        qp.append_pair("code_challenge_method", &pkce.method);
        qp.append_pair("state", state);
        if cfg.provider_id == "google-ai-ultra" {
            qp.append_pair("access_type", "offline");
            qp.append_pair("prompt", "consent");
        }
    }
    Ok(url.to_string())
}

/// Exchanged / refreshed OAuth token bundle persisted (AES-256-GCM encrypted) in `inference_providers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OAuthTokenBundle {
    pub kind: String,
    pub access: String,
    pub refresh: String,
    pub expires_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chatgpt_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dpop_key: Option<DpopJwk>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dpop_nonce: Option<String>,
}

/// Perform a real HTTP OAuth 2.0 PKCE `authorization_code` -> token exchange against `cfg.token_url`.
///
/// - Sends `grant_type=authorization_code`, `code`, `code_verifier`, `client_id`, `redirect_uri`.
/// - When `cfg.use_dpop` is true (e.g., `google-ai-ultra`), signs and attaches a real RFC 9449
///   `DPoP` proof JWT (`ES256`), retries up to 2 times on `use_dpop_nonce`, and verifies
///   `cfg.required_scope` (`peruserquota`) is present in the granted scope!
pub async fn exchange_oauth_authorization_code(
    client: &reqwest::Client,
    cfg: &OAuthProviderConfig,
    code: &str,
    code_verifier: &str,
    redirect_uri: &str,
    state: &str,
    dpop_key: Option<&DpopJwk>,
) -> Result<OAuthTokenBundle, String> {
    if code.trim().is_empty() {
        return Err("Authorization code must not be empty".to_owned());
    }
    if code_verifier.trim().is_empty() {
        return Err("PKCE code_verifier must not be empty".to_owned());
    }
    if cfg.use_dpop && dpop_key.is_none() {
        return Err(format!(
            "Provider '{}' requires an ECDSA P-256 dpopKey for token exchange",
            cfg.provider_id
        ));
    }

    let (val, final_nonce) = post_oauth_token_request(
        client,
        cfg,
        &[
            ("grant_type", "authorization_code"),
            ("code", code.trim()),
            ("code_verifier", code_verifier.trim()),
            ("client_id", cfg.client_id.as_str()),
            ("redirect_uri", redirect_uri),
            ("state", state),
        ],
        dpop_key,
        None,
    )
    .await?;

    parse_oauth_token_response(cfg, &val, None, dpop_key.cloned(), final_nonce)
}

/// Perform a real HTTP OAuth 2.0 `refresh_token` rotation against `cfg.token_url`.
pub async fn refresh_oauth_token(
    client: &reqwest::Client,
    cfg: &OAuthProviderConfig,
    existing: &OAuthTokenBundle,
) -> Result<OAuthTokenBundle, String> {
    if existing.refresh.trim().is_empty() {
        return Err("Cannot refresh OAuth credentials: missing refresh token".to_owned());
    }
    if cfg.use_dpop && existing.dpop_key.is_none() {
        return Err(format!(
            "Provider '{}' requires dpopKey for OAuth token refresh",
            cfg.provider_id
        ));
    }

    let (val, final_nonce) = post_oauth_token_request(
        client,
        cfg,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", existing.refresh.as_str()),
            ("client_id", cfg.client_id.as_str()),
        ],
        existing.dpop_key.as_ref(),
        existing.dpop_nonce.as_deref(),
    )
    .await?;

    let mut refreshed = parse_oauth_token_response(
        cfg,
        &val,
        Some(existing.refresh.as_str()),
        existing.dpop_key.clone(),
        final_nonce.or_else(|| existing.dpop_nonce.clone()),
    )?;
    if refreshed.scope.is_none() {
        refreshed.scope = existing.scope.clone();
    }
    if refreshed.chatgpt_account_id.is_none() {
        refreshed.chatgpt_account_id = existing.chatgpt_account_id.clone();
    }
    Ok(refreshed)
}

/// Parsed stored OAuth credentials from `inference_providers.credentials_enc`, compatible with
/// both BotSeat's `OAuthTokenBundle` (`expiresAt` RFC3339) and PI Agent migrated entries
/// (numeric `expires` in Unix seconds or milliseconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOAuthCredentials {
    pub bundle: OAuthTokenBundle,
    pub has_expiry: bool,
}

impl StoredOAuthCredentials {
    /// Returns `true` when the stored expiry timestamp is known and within the refresh window.
    pub fn needs_proactive_refresh(&self, now: DateTime<Utc>) -> bool {
        self.has_expiry && self.bundle.expires_at <= now + ChronoDuration::seconds(60)
    }
}

fn parse_expiry_value(val: &Value) -> Option<DateTime<Utc>> {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return Some(dt.with_timezone(&Utc));
            }
            if let Ok(num) = trimmed.parse::<i64>() {
                return parse_unix_timestamp(num);
            }
            None
        }
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f as i64))
            .and_then(parse_unix_timestamp),
        _ => None,
    }
}

fn parse_unix_timestamp(raw: i64) -> Option<DateTime<Utc>> {
    if raw <= 0 {
        return None;
    }
    if raw >= 100_000_000_000 {
        DateTime::from_timestamp_millis(raw)
    } else {
        DateTime::from_timestamp(raw, 0)
    }
}

/// Extract a refreshable OAuth token bundle from a decrypted `credentials_enc` JSON object.
/// Returns `None` when the payload does not contain a non-empty refresh token.
pub fn parse_stored_oauth_credentials(creds: &Value) -> Option<StoredOAuthCredentials> {
    let obj = creds.as_object()?;
    let refresh = obj
        .get("refresh")
        .or_else(|| obj.get("refreshToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let access = obj
        .get("access")
        .or_else(|| obj.get("accessToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let parsed_expiry = obj
        .get("expiresAt")
        .and_then(parse_expiry_value)
        .or_else(|| obj.get("expires").and_then(parse_expiry_value));
    let scope = obj
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let token_type = obj
        .get("tokenType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let chatgpt_account_id = obj
        .get("chatgptAccountId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let dpop_key = obj
        .get("dpopKey")
        .and_then(|v| serde_json::from_value::<DpopJwk>(v.clone()).ok());
    let dpop_nonce = obj
        .get("dpopNonce")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Some(StoredOAuthCredentials {
        bundle: OAuthTokenBundle {
            kind: "oauth".to_owned(),
            access,
            refresh,
            expires_at: parsed_expiry.unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
            scope,
            token_type,
            chatgpt_account_id,
            dpop_key,
            dpop_nonce,
        },
        has_expiry: parsed_expiry.is_some(),
    })
}

/// Merge a refreshed `OAuthTokenBundle` back into an existing `credentials_enc` JSON object,
/// preserving unrelated metadata such as `accountSlots`, `email`, and `accountId`.
pub fn merge_refreshed_oauth_credentials(existing: &Value, refreshed: &OAuthTokenBundle) -> Value {
    let mut map = existing.as_object().cloned().unwrap_or_default();
    map.insert("kind".to_owned(), json!("oauth"));
    map.insert("access".to_owned(), json!(refreshed.access));
    map.remove("accessToken");
    map.insert("refresh".to_owned(), json!(refreshed.refresh));
    map.remove("refreshToken");
    map.insert("expiresAt".to_owned(), json!(refreshed.expires_at));
    map.remove("expires");
    if let Some(scope) = &refreshed.scope {
        map.insert("scope".to_owned(), json!(scope));
    }
    if let Some(token_type) = &refreshed.token_type {
        map.insert("tokenType".to_owned(), json!(token_type));
    }
    if let Some(acct) = &refreshed.chatgpt_account_id {
        map.insert("chatgptAccountId".to_owned(), json!(acct));
    }
    if let Some(dpop_key) = &refreshed.dpop_key
        && let Ok(v) = serde_json::to_value(dpop_key)
    {
        map.insert("dpopKey".to_owned(), v);
    }
    if let Some(nonce) = &refreshed.dpop_nonce {
        map.insert("dpopNonce".to_owned(), json!(nonce));
    }
    Value::Object(map)
}

async fn post_oauth_token_request(
    client: &reqwest::Client,
    cfg: &OAuthProviderConfig,
    params: &[(&str, &str)],
    dpop_key: Option<&DpopJwk>,
    initial_nonce: Option<&str>,
) -> Result<(Value, Option<String>), String> {
    let mut nonce = initial_nonce.map(str::to_owned);

    for attempt in 0..=MAX_DPOP_NONCE_RETRIES {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        if cfg.use_dpop {
            let jwk = dpop_key.ok_or_else(|| "Missing DPoP key".to_owned())?;
            let proof = sign_dpop_proof(jwk, "POST", &cfg.token_url, None, nonce.as_deref())?;
            if let Ok(v) = HeaderValue::from_str(&proof) {
                headers.insert(HeaderName::from_static("dpop"), v);
            }
        }

        let req = if cfg.token_body_json {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            let mut map = serde_json::Map::new();
            for (k, v) in params {
                if !v.is_empty() {
                    map.insert((*k).to_owned(), json!(v));
                }
            }
            client
                .post(&cfg.token_url)
                .headers(headers)
                .json(&Value::Object(map))
                .timeout(Duration::from_secs(OAUTH_HTTP_TIMEOUT_SECS))
        } else {
            let form_pairs: Vec<(&str, &str)> = params
                .iter()
                .copied()
                .filter(|(k, v)| *k != "state" && !v.is_empty())
                .collect();
            client
                .post(&cfg.token_url)
                .headers(headers)
                .form(&form_pairs)
                .timeout(Duration::from_secs(OAUTH_HTTP_TIMEOUT_SECS))
        };

        let resp = req
            .send()
            .await
            .map_err(|e| format!("OAuth token request to '{}' failed: {e}", cfg.token_url))?;

        let next_nonce = resp
            .headers()
            .get("dpop-nonce")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();

        if status.is_success() {
            let val: Value = serde_json::from_str(&body_text)
                .map_err(|e| format!("OAuth token endpoint returned invalid JSON: {e}"))?;
            return Ok((val, next_nonce.or(nonce)));
        }

        if cfg.use_dpop
            && attempt < MAX_DPOP_NONCE_RETRIES
            && body_text.to_ascii_lowercase().contains("use_dpop_nonce")
            && next_nonce.is_some()
        {
            nonce = next_nonce;
            continue;
        }

        let err_desc = serde_json::from_str::<Value>(&body_text)
            .ok()
            .and_then(|v| {
                v.get("error_description")
                    .or_else(|| v.get("error"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| body_text.chars().take(240).collect());
        return Err(format!(
            "OAuth token endpoint rejected request (HTTP {}): {err_desc}",
            status.as_u16()
        ));
    }

    Err("OAuth DPoP nonce negotiation exhausted".to_owned())
}

fn parse_oauth_token_response(
    cfg: &OAuthProviderConfig,
    val: &Value,
    fallback_refresh: Option<&str>,
    dpop_key: Option<DpopJwk>,
    dpop_nonce: Option<String>,
) -> Result<OAuthTokenBundle, String> {
    let access = val
        .get("access_token")
        .or_else(|| val.get("access"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "OAuth token response missing access_token".to_owned())?
        .to_owned();

    let refresh = val
        .get("refresh_token")
        .or_else(|| val.get("refresh"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(fallback_refresh)
        .ok_or_else(|| "OAuth token response missing refresh_token".to_owned())?
        .to_owned();

    let expires_in = val
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|&s| s > 0)
        .unwrap_or(3600);
    // Apply 60s safety margin matching standard OAuth refresh windows
    let expires_at = Utc::now() + ChronoDuration::seconds((expires_in - 60).max(30));

    let scope = val
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if let Some(req_scope) = cfg.required_scope.as_deref()
        && (fallback_refresh.is_none() || scope.is_some())
    {
        let granted = scope.as_deref().unwrap_or_default();
        if !granted.contains(req_scope) {
            return Err(format!(
                "OAuth token response missing required scope '{req_scope}' (granted: '{granted}')"
            ));
        }
    }

    let token_type = val
        .get("token_type")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let chatgpt_account_id = val
        .get("chatgpt_account_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| extract_chatgpt_account_id_from_jwt(&access));

    Ok(OAuthTokenBundle {
        kind: "oauth".to_owned(),
        access,
        refresh,
        expires_at,
        scope,
        token_type,
        chatgpt_account_id,
        dpop_key,
        dpop_nonce,
    })
}

fn extract_chatgpt_account_id_from_jwt(jwt: &str) -> Option<String> {
    let payload_b64 = jwt.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD.decode(payload_b64.as_bytes()).ok()?;
    let val: Value = serde_json::from_slice(&decoded).ok()?;
    val.get("https://api.openai.com/auth")
        .and_then(|a| a.get("chatgpt_account_id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// Validate locally imported subscription credentials (`FP-062` Requirement 3.3).
///
/// For `google-ai-ultra`, requires non-empty `access`, `refresh`, AND complete 5-element `dpopKey`.
/// For `openai-codex` / `claude-code`, requires non-empty `access`.
pub fn validate_imported_subscription_credentials(
    provider_id: &str,
    creds: &Value,
) -> Result<(), String> {
    let access = creds
        .get("access")
        .or_else(|| creds.get("accessToken"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if access.is_empty() {
        return Err(format!(
            "Imported credentials for '{provider_id}' are missing 'access' token"
        ));
    }

    if provider_template_id(provider_id) == "google-ai-ultra" {
        let refresh = creds
            .get("refresh")
            .or_else(|| creds.get("refreshToken"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if refresh.is_empty() {
            return Err(
                "google-ai-ultra credentials require a non-empty 'refresh' token".to_owned(),
            );
        }
        let dpop_val = creds
            .get("dpopKey")
            .ok_or_else(|| "google-ai-ultra credentials require a complete 'dpopKey'".to_owned())?;
        let dpop: DpopJwk = serde_json::from_value(dpop_val.clone())
            .map_err(|e| format!("Invalid google-ai-ultra dpopKey: {e}"))?;
        dpop.validate()?;
    }

    Ok(())
}

fn extract_p256_private_scalar(pkcs8: &[u8]) -> Option<&[u8]> {
    for i in 0..pkcs8.len().saturating_sub(37) {
        if pkcs8[i..i + 5] == [0x02, 0x01, 0x01, 0x04, 0x20] {
            return Some(&pkcs8[i + 5..i + 37]);
        }
    }
    None
}

fn build_p256_pkcs8_from_jwk(jwk: &DpopJwk) -> Result<Vec<u8>, String> {
    let x = URL_SAFE_NO_PAD
        .decode(jwk.x.as_bytes())
        .map_err(|_| "Invalid JWK x".to_owned())?;
    let y = URL_SAFE_NO_PAD
        .decode(jwk.y.as_bytes())
        .map_err(|_| "Invalid JWK y".to_owned())?;
    let d = URL_SAFE_NO_PAD
        .decode(jwk.d.as_bytes())
        .map_err(|_| "Invalid JWK d".to_owned())?;
    if x.len() != 32 || y.len() != 32 || d.len() != 32 {
        return Err("P-256 JWK coordinates must each be 32 bytes".to_owned());
    }

    let mut pub_point = Vec::with_capacity(65);
    pub_point.push(0x04);
    pub_point.extend_from_slice(&x);
    pub_point.extend_from_slice(&y);

    let mut pub_tagged = vec![0xa1, 0x44, 0x03, 0x42, 0x00];
    pub_tagged.extend_from_slice(&pub_point);

    let mut ec_priv_body = vec![0x02, 0x01, 0x01, 0x04, 0x20];
    ec_priv_body.extend_from_slice(&d);
    ec_priv_body.extend_from_slice(&pub_tagged);

    let mut ec_priv = vec![0x30, ec_priv_body.len() as u8];
    ec_priv.extend_from_slice(&ec_priv_body);

    let alg_id: &[u8] = &[
        0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86,
        0x48, 0xce, 0x3d, 0x03, 0x01, 0x07,
    ];

    let mut pkcs8_body = vec![0x02, 0x01, 0x00];
    pkcs8_body.extend_from_slice(alg_id);
    pkcs8_body.push(0x04);
    pkcs8_body.push(ec_priv.len() as u8);
    pkcs8_body.extend_from_slice(&ec_priv);

    let mut pkcs8 = vec![0x30, 0x81, pkcs8_body.len() as u8];
    pkcs8.extend_from_slice(&pkcs8_body);
    Ok(pkcs8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_signs_rfc9449_dpop_proof_from_raw_jwk() {
        let pkce = generate_pkce_pair().unwrap();
        assert_eq!(pkce.method, "S256");
        assert!(!pkce.verifier.is_empty());
        assert!(!pkce.challenge.is_empty());

        let mut jwk = generate_dpop_jwk().unwrap();
        jwk.validate().unwrap();
        let jwt1 = sign_dpop_proof(
            &jwk,
            "POST",
            "https://generativelanguage.googleapis.com/v1beta/interactions:createPerUserQuota?foo=1",
            Some("ya29.access"),
            Some("server-nonce-1"),
        )
        .unwrap();
        assert_eq!(jwt1.split('.').count(), 3);

        jwk.pkcs8_b64 = None;
        let jwt2 = sign_dpop_proof(
            &jwk,
            "POST",
            "https://generativelanguage.googleapis.com/v1beta/interactions:createPerUserQuota",
            Some("ya29.access"),
            None,
        )
        .unwrap();
        assert_eq!(jwt2.split('.').count(), 3);

        assert!(
            validate_imported_subscription_credentials(
                "google-ai-ultra",
                &json!({
                    "access": "ya29.ok",
                    "refresh": "1//refresh",
                    "dpopKey": { "kty": "EC", "crv": "P-256", "x": jwk.x, "y": jwk.y }
                })
            )
            .is_err()
        );
        assert!(
            validate_imported_subscription_credentials(
                "google-ai-ultra",
                &json!({
                    "access": "ya29.ok",
                    "refresh": "1//refresh",
                    "dpopKey": jwk
                })
            )
            .is_ok()
        );
    }

    #[test]
    fn default_oauth_configs_cover_real_providers_and_reject_unknown() {
        let codex = default_oauth_provider_config("openai-codex").unwrap();
        assert!(codex.token_url.contains("auth.openai.com"));
        let claude = default_oauth_provider_config("claude-code").unwrap();
        assert!(claude.token_url.contains("claude.com"));
        let google = default_oauth_provider_config("google-ai-ultra").unwrap();
        assert!(google.use_dpop);
        assert_eq!(google.required_scope.as_deref(), Some("peruserquota"));
        assert!(default_oauth_provider_config("unknown-provider").is_err());
    }

    #[test]
    fn parses_stored_oauth_expiry_formats_and_merges_refreshed_bundle() {
        let now = Utc::now();
        let past_ms = (now - ChronoDuration::minutes(5)).timestamp_millis();
        let future_sec = (now + ChronoDuration::minutes(30)).timestamp();
        let jwk = generate_dpop_jwk().unwrap();

        let legacy_ms = json!({
            "access": "ya29.old",
            "refresh": "1//ref",
            "expires": past_ms,
            "email": "u@example.com",
            "accountSlots": [{"profileId": "default"}],
            "dpopKey": jwk,
        });
        let parsed = parse_stored_oauth_credentials(&legacy_ms).unwrap();
        assert!(parsed.has_expiry);
        assert!(parsed.needs_proactive_refresh(now));
        assert!(parsed.bundle.dpop_key.is_some());

        let legacy_sec = json!({
            "access": "ya29.fresh",
            "refresh": "1//ref",
            "expires": future_sec,
        });
        let parsed_sec = parse_stored_oauth_credentials(&legacy_sec).unwrap();
        assert!(parsed_sec.has_expiry);
        assert!(!parsed_sec.needs_proactive_refresh(now));

        let refreshed = OAuthTokenBundle {
            kind: "oauth".to_owned(),
            access: "ya29.new".to_owned(),
            refresh: "1//ref-new".to_owned(),
            expires_at: now + ChronoDuration::hours(1),
            scope: Some("openid peruserquota".to_owned()),
            token_type: Some("DPoP".to_owned()),
            chatgpt_account_id: None,
            dpop_key: parsed.bundle.dpop_key.clone(),
            dpop_nonce: Some("nonce-2".to_owned()),
        };
        let merged = merge_refreshed_oauth_credentials(&legacy_ms, &refreshed);
        assert_eq!(merged["access"], "ya29.new");
        assert_eq!(merged["refresh"], "1//ref-new");
        assert_eq!(merged["email"], "u@example.com");
        assert_eq!(merged["accountSlots"][0]["profileId"], "default");
        assert_eq!(merged["dpopNonce"], "nonce-2");
        assert!(merged.get("expires").is_none());
        assert!(merged.get("expiresAt").is_some());
        let reparsed = parse_stored_oauth_credentials(&merged).unwrap();
        assert!(!reparsed.needs_proactive_refresh(now));
    }
}
