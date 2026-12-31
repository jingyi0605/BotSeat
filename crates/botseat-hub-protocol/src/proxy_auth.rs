//! Ed25519 reverse-proxy authentication context (`x-botseat-hub-*`) and key rotation DTOs.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::errors::ProtocolError;

/// Maximum allowed clock skew between Hub signature `issuedAt` and verifier wall clock (±5 min).
pub const HUB_PROXY_CLOCK_SKEW_SECS: i64 = 5 * 60;

/// Decoded JSON payload carried in `x-botseat-hub-context`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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
    /// Verified client type bound to the Hub session (`desktop` | `web` | `mobile` | `admin_web`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_type: Option<String>,
}

/// Single Ed25519 signing public key entry returned by `GET /api/v1/internal/signing-public-key`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SigningPublicKeyItem {
    pub key_id: String,
    pub public_key_pem: String,
}

/// Response shape for `GET /api/v1/internal/signing-public-key` supporting active key + rotation list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SigningPublicKeysResponse {
    #[serde(default)]
    pub key_id: Option<String>,
    #[serde(default)]
    pub public_key_pem: Option<String>,
    #[serde(default)]
    pub keys: Vec<SigningPublicKeyItem>,
}

/// Validate that `issued_at` is valid RFC 3339 and within `±HUB_PROXY_CLOCK_SKEW_SECS` of `now`.
pub fn validate_issued_at_window(
    issued_at: &str,
    now: DateTime<Utc>,
) -> Result<DateTime<Utc>, ProtocolError> {
    let parsed = DateTime::parse_from_rfc3339(issued_at)
        .map_err(|e| ProtocolError::InvalidTimestamp(e.to_string()))?
        .with_timezone(&Utc);
    let skew = (now - parsed).num_seconds().abs();
    if skew > HUB_PROXY_CLOCK_SKEW_SECS {
        return Err(ProtocolError::ClockSkewExceeded {
            max_skew_secs: HUB_PROXY_CLOCK_SKEW_SECS,
        });
    }
    Ok(parsed)
}

/// Signed `x-botseat-hub-*` header values produced by Hub for reverse-proxying.
#[cfg(feature = "crypto")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedProxyHeaderValues {
    pub context_b64: String,
    pub signature_b64: String,
    pub key_id: String,
}

/// Encode `HubProxyContext` as Base64URL JSON and sign the Base64URL string bytes with Ed25519.
#[cfg(feature = "crypto")]
pub fn encode_and_sign_proxy_context(
    context: &HubProxyContext,
    pkcs8_private_key_der: &[u8],
    key_id: impl Into<String>,
) -> Result<SignedProxyHeaderValues, ProtocolError> {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use ring::signature::Ed25519KeyPair;

    let keypair = Ed25519KeyPair::from_pkcs8(pkcs8_private_key_der)
        .or_else(|_| Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8_private_key_der))
        .map_err(|e| ProtocolError::InvalidKey(e.to_string()))?;
    let json_bytes =
        serde_json::to_vec(context).map_err(|e| ProtocolError::InvalidEncoding(e.to_string()))?;
    let context_b64 = URL_SAFE_NO_PAD.encode(&json_bytes);
    let sig = keypair.sign(context_b64.as_bytes());
    let signature_b64 = URL_SAFE_NO_PAD.encode(sig.as_ref());

    Ok(SignedProxyHeaderValues {
        context_b64,
        signature_b64,
        key_id: key_id.into(),
    })
}

/// Verify an Ed25519 signature over `context_b64` using a 32-byte raw public key and decode `HubProxyContext`.
#[cfg(feature = "crypto")]
pub fn verify_and_decode_proxy_context(
    context_b64: &str,
    signature_b64: &str,
    raw_ed25519_public_key: &[u8],
    now: DateTime<Utc>,
) -> Result<HubProxyContext, ProtocolError> {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use ring::signature::{ED25519, UnparsedPublicKey};

    let sig_bytes = URL_SAFE_NO_PAD
        .decode(signature_b64.trim())
        .or_else(|_| STANDARD.decode(signature_b64.trim()))
        .map_err(|e| ProtocolError::InvalidEncoding(e.to_string()))?;

    let verifier = UnparsedPublicKey::new(&ED25519, raw_ed25519_public_key);
    verifier
        .verify(context_b64.as_bytes(), &sig_bytes)
        .map_err(|_| ProtocolError::InvalidSignature)?;

    let json_bytes = URL_SAFE_NO_PAD
        .decode(context_b64.trim())
        .or_else(|_| STANDARD.decode(context_b64.trim()))
        .map_err(|e| ProtocolError::InvalidEncoding(e.to_string()))?;
    let ctx: HubProxyContext = serde_json::from_slice(&json_bytes)
        .map_err(|e| ProtocolError::InvalidEncoding(e.to_string()))?;
    validate_issued_at_window(&ctx.issued_at, now)?;
    Ok(ctx)
}

#[cfg(all(test, feature = "crypto"))]
mod tests {
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    use super::*;

    #[test]
    fn signs_and_verifies_proxy_context_roundtrip() {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let keypair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let now = Utc::now();

        let ctx = HubProxyContext {
            enterprise_id: "ent-1".to_owned(),
            member_id: "mem-1".to_owned(),
            session_id: "sess-1".to_owned(),
            auth_version: Some(serde_json::json!(1)),
            member_type: Some("employee".to_owned()),
            trace_id: Some("trace-1".to_owned()),
            issued_at: now.to_rfc3339(),
            username: Some("alice".to_owned()),
            display_name: Some("Alice".to_owned()),
            email: Some("alice@example.com".to_owned()),
            client_type: Some("desktop".to_owned()),
        };

        let signed = encode_and_sign_proxy_context(&ctx, pkcs8.as_ref(), "k-v1").unwrap();
        let decoded = verify_and_decode_proxy_context(
            &signed.context_b64,
            &signed.signature_b64,
            keypair.public_key().as_ref(),
            now,
        )
        .unwrap();
        assert_eq!(decoded, ctx);

        // Tampered context fails verification
        let bad = verify_and_decode_proxy_context(
            &format!("{}A", signed.context_b64),
            &signed.signature_b64,
            keypair.public_key().as_ref(),
            now,
        );
        assert_eq!(bad, Err(ProtocolError::InvalidSignature));
    }
}
