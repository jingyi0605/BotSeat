//! End-to-end encrypted push envelope v1 (AES-256-GCM).
//!
//! Wire format: `enc = base64url_nopad(nonce[12] || ciphertext || tag[16])`, with
//! AAD = `"botseat-push-v1:" || notificationScope || ":" || keyVersion`.
//! The plaintext is the UTF-8 JSON encoding of [`PushEnvelopePlain`].

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Envelope format version.
pub const PUSH_ENVELOPE_VERSION: u32 = 1;
/// Payload key length in bytes (AES-256).
pub const PUSH_PAYLOAD_KEY_LEN: usize = 32;
/// AES-GCM nonce length in bytes.
pub const PUSH_NONCE_LEN: usize = 12;
/// Maximum title length in UTF-8 bytes before encryption.
pub const PUSH_MAX_TITLE_BYTES: usize = 200;
/// Maximum body length in UTF-8 bytes before encryption (ellipsis included).
pub const PUSH_MAX_BODY_BYTES: usize = 1200;

const AAD_PREFIX: &str = "botseat-push-v1:";
const ELLIPSIS: &str = "…";

/// Envelope plaintext.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushEnvelopePlain {
    pub v: u32,
    /// `message` / `decision` / `outcome` / `test`.
    pub kind: String,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_id: Option<String>,
    /// RFC 3339 timestamp.
    pub sent_at: String,
}

impl PushEnvelopePlain {
    /// Apply title/body length limits so the encrypted envelope always fits inside the
    /// APNs / FCM 4096 byte payload limit.
    pub fn truncated(mut self) -> Self {
        self.title = truncate_utf8(&self.title, PUSH_MAX_TITLE_BYTES);
        self.body = truncate_utf8(&self.body, PUSH_MAX_BODY_BYTES);
        self
    }
}

/// Envelope encryption errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PushEnvelopeError {
    #[error("payload key must be {PUSH_PAYLOAD_KEY_LEN} bytes")]
    InvalidKey,
    #[error("envelope is not valid base64url")]
    InvalidEncoding,
    #[error("envelope is too short")]
    TooShort,
    #[error("envelope decryption failed")]
    Decrypt,
    #[error("envelope plaintext is not valid: {0}")]
    InvalidPlaintext(String),
}

/// Additional authenticated data binding a ciphertext to one server scope and key version.
pub fn envelope_aad(scope: &str, key_version: u32) -> Vec<u8> {
    format!("{AAD_PREFIX}{scope}:{key_version}").into_bytes()
}

/// Encrypt `plain` (after applying length limits) with a caller-supplied random nonce.
pub fn seal(
    key: &[u8],
    key_version: u32,
    scope: &str,
    nonce: &[u8; PUSH_NONCE_LEN],
    plain: &PushEnvelopePlain,
) -> Result<String, PushEnvelopeError> {
    let cipher = cipher(key)?;
    let plain = plain.clone().truncated();
    let msg = serde_json::to_vec(&plain)
        .map_err(|err| PushEnvelopeError::InvalidPlaintext(err.to_string()))?;
    let aad = envelope_aad(scope, key_version);
    let ct = cipher
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: &msg,
                aad: &aad,
            },
        )
        .map_err(|_| PushEnvelopeError::Decrypt)?;
    let mut out = Vec::with_capacity(PUSH_NONCE_LEN + ct.len());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&ct);
    Ok(URL_SAFE_NO_PAD.encode(out))
}

/// Decrypt an envelope produced by [`seal`].
pub fn open(
    key: &[u8],
    key_version: u32,
    scope: &str,
    enc: &str,
) -> Result<PushEnvelopePlain, PushEnvelopeError> {
    let cipher = cipher(key)?;
    let raw = URL_SAFE_NO_PAD
        .decode(enc.trim().trim_end_matches('='))
        .map_err(|_| PushEnvelopeError::InvalidEncoding)?;
    if raw.len() < PUSH_NONCE_LEN + 16 {
        return Err(PushEnvelopeError::TooShort);
    }
    let (nonce, ct) = raw.split_at(PUSH_NONCE_LEN);
    let aad = envelope_aad(scope, key_version);
    let msg = cipher
        .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: &aad })
        .map_err(|_| PushEnvelopeError::Decrypt)?;
    serde_json::from_slice(&msg).map_err(|err| PushEnvelopeError::InvalidPlaintext(err.to_string()))
}

/// Truncate `text` to at most `max_bytes` UTF-8 bytes on a char boundary, appending an
/// ellipsis when anything was cut (the ellipsis counts toward the limit).
pub fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let budget = max_bytes.saturating_sub(ELLIPSIS.len());
    let mut end = budget.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].trim_end().to_owned();
    out.push_str(ELLIPSIS);
    out
}

fn cipher(key: &[u8]) -> Result<Aes256Gcm, PushEnvelopeError> {
    if key.len() != PUSH_PAYLOAD_KEY_LEN {
        return Err(PushEnvelopeError::InvalidKey);
    }
    Aes256Gcm::new_from_slice(key).map_err(|_| PushEnvelopeError::InvalidKey)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PushEnvelopePlain {
        PushEnvelopePlain {
            v: PUSH_ENVELOPE_VERSION,
            kind: "message".into(),
            title: "Research Bot".into(),
            body: "Summary ready: 3 findings".into(),
            channel_id: Some("0193f2b4-0000-7000-8000-000000000001".into()),
            message_id: Some("0193f2b4-0000-7000-8000-000000000002".into()),
            thread_id: None,
            outcome_id: None,
            decision_id: None,
            sent_at: "2026-12-30T08:00:00Z".into(),
        }
    }

    const KEY: [u8; 32] = [7u8; 32];
    const NONCE: [u8; 12] = [1u8; 12];
    const SCOPE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn round_trip() {
        let enc = seal(&KEY, 1, SCOPE, &NONCE, &sample()).unwrap();
        assert_eq!(open(&KEY, 1, SCOPE, &enc).unwrap(), sample());
    }

    #[test]
    fn aad_binds_scope_and_version() {
        let enc = seal(&KEY, 1, SCOPE, &NONCE, &sample()).unwrap();
        assert_eq!(open(&KEY, 2, SCOPE, &enc), Err(PushEnvelopeError::Decrypt));
        let other_scope = "b".repeat(64);
        assert_eq!(
            open(&KEY, 1, &other_scope, &enc),
            Err(PushEnvelopeError::Decrypt)
        );
        assert_eq!(
            open(&[8u8; 32], 1, SCOPE, &enc),
            Err(PushEnvelopeError::Decrypt)
        );
    }

    #[test]
    fn tampering_any_byte_fails() {
        let enc = seal(&KEY, 1, SCOPE, &NONCE, &sample()).unwrap();
        let raw = URL_SAFE_NO_PAD.decode(&enc).unwrap();
        for i in 0..raw.len() {
            let mut bad = raw.clone();
            bad[i] ^= 0x01;
            let bad_enc = URL_SAFE_NO_PAD.encode(&bad);
            assert!(open(&KEY, 1, SCOPE, &bad_enc).is_err(), "byte {i}");
        }
    }

    #[test]
    fn rejects_bad_key_length() {
        assert_eq!(
            seal(&[0u8; 16], 1, SCOPE, &NONCE, &sample()),
            Err(PushEnvelopeError::InvalidKey)
        );
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        let text = "你好".repeat(1000);
        let out = truncate_utf8(&text, PUSH_MAX_BODY_BYTES);
        assert!(out.len() <= PUSH_MAX_BODY_BYTES);
        assert!(out.ends_with(ELLIPSIS));
        assert_eq!(truncate_utf8("short", 10), "short");
    }

    #[test]
    fn worst_case_envelope_fits_apns_limit() {
        let mut plain = sample();
        plain.title = "标".repeat(500);
        plain.body = "😀".repeat(2000);
        plain.thread_id = Some("0193f2b4-0000-7000-8000-000000000003".into());
        plain.outcome_id = Some("0193f2b4-0000-7000-8000-000000000004".into());
        plain.decision_id = Some("0193f2b4-0000-7000-8000-000000000005".into());
        let enc = seal(&KEY, 1, SCOPE, &NONCE, &plain).unwrap();
        let payload = serde_json::json!({
            "aps": {
                "alert": { "loc-key": "PUSH_GENERIC_BODY" },
                "mutable-content": 1,
                "sound": "default",
                "badge": 99999,
                "thread-id": "0193f2b4-0000-7000-8000-000000000001"
            },
            "bs": { "v": 1, "sc": SCOPE, "kv": 1, "enc": enc }
        });
        assert!(serde_json::to_vec(&payload).unwrap().len() <= 4096);
    }
}
