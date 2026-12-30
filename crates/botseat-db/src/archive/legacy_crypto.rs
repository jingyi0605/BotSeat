//! Decryptors for legacy OutcomeGo (Node.js) AES-256-GCM secret formats and JSONB secret
//! re-encryption helpers used during `PortableArchive` export/import.
//!
//! Node.js OutcomeGo encrypts secrets with wire layout `[iv (12B)][authTag (16B)][ciphertext]`,
//! whereas Rust `aes_gcm` expects `[ciphertext][authTag (16B)]`.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::crypto::{decrypt_secret, encrypt_secret, reencrypt_secret};
use crate::error::DbError;

const LEGACY_VOICE_KEY_PREFIXES: &[&str] = &[
    "openteam-voice-settings-v1:",
    "outcomego-voice-settings-v1:",
    "botseat-voice-settings-v1:",
];
const LEGACY_TRANSCRIPTION_KEY_PREFIXES: &[&str] = &[
    "openteam-transcription-v1:",
    "outcomego-transcription-v1:",
    "botseat-transcription-v1:",
];
const LEGACY_APNS_KEY_PREFIXES: &[&str] = &[
    "botseat-apns-v1:",
    "outcomego-apns-v1:",
    "openteam-apns-v1:",
];
const LEGACY_APNS_CIPHER_PREFIX: &str = "enc:v1:";

fn derive_legacy_sha256_key(prefix: &str, secret: &[u8]) -> Result<[u8; 32], DbError> {
    if secret.is_empty() {
        return Err(DbError::Crypto(
            "legacy secret material must not be empty".to_owned(),
        ));
    }
    let mut hasher = Sha256::new();
    hasher.update(prefix.as_bytes());
    hasher.update(secret);
    let digest = hasher.finalize();
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    Ok(key)
}

fn decrypt_node_gcm(
    key: &[u8; 32],
    encoded_base64: &str,
    aad: Option<&[u8]>,
) -> Result<String, DbError> {
    let bytes = STANDARD
        .decode(encoded_base64.trim())
        .map_err(|e| DbError::Crypto(format!("invalid legacy base64 ciphertext: {e}")))?;
    if bytes.len() < 12 + 16 {
        return Err(DbError::Crypto(
            "legacy AES-256-GCM ciphertext is truncated".to_owned(),
        ));
    }
    let iv = &bytes[..12];
    let tag = &bytes[12..28];
    let ct = &bytes[28..];

    let mut combined = Vec::with_capacity(ct.len() + tag.len());
    combined.extend_from_slice(ct);
    combined.extend_from_slice(tag);

    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|e| DbError::Crypto(format!("invalid AES-256-GCM key: {e}")))?;
    let nonce = Nonce::from_slice(iv);
    let plain = match aad {
        Some(a) => cipher.decrypt(
            nonce,
            Payload {
                msg: &combined,
                aad: a,
            },
        ),
        None => cipher.decrypt(nonce, combined.as_slice()),
    }
    .map_err(|_| DbError::Crypto("legacy AES-256-GCM decryption failed".to_owned()))?;

    String::from_utf8(plain)
        .map_err(|e| DbError::Crypto(format!("decrypted legacy secret is not UTF-8: {e}")))
}

fn decrypt_with_prefixes(
    prefixes: &[&str],
    secret: &[u8],
    encoded: &str,
    aad: Option<&[u8]>,
) -> Result<String, DbError> {
    let mut last_err = None;
    for prefix in prefixes {
        let key = derive_legacy_sha256_key(prefix, secret)?;
        match decrypt_node_gcm(&key, encoded, aad) {
            Ok(plain) => return Ok(plain),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err
        .unwrap_or_else(|| DbError::Crypto("legacy AES-256-GCM decryption failed".to_owned())))
}

/// Decrypt an OutcomeGo `VoiceSettings` encrypted API key (`OUTCOMEGO_AUTH_SECRET` / `BOTSEAT_AUTH_SECRET`).
pub fn decrypt_legacy_voice_secret(auth_secret: &[u8], encoded: &str) -> Result<String, DbError> {
    decrypt_with_prefixes(LEGACY_VOICE_KEY_PREFIXES, auth_secret, encoded, None)
}

/// Decrypt an OutcomeGo `agent-data/transcription.json` encrypted API key (`OUTCOMEGO_AUTH_SECRET` / `BOTSEAT_AUTH_SECRET`).
pub fn decrypt_legacy_transcription_secret(
    auth_secret: &[u8],
    encoded: &str,
) -> Result<String, DbError> {
    decrypt_with_prefixes(
        LEGACY_TRANSCRIPTION_KEY_PREFIXES,
        auth_secret,
        encoded,
        None,
    )
}

/// Decrypt an OutcomeGo `ApnsSettings.encryptedPrivateKey` (`OUTCOMEGO_CONTROL_TOKEN` / `BOTSEAT_CONTROL_TOKEN` + AAD).
pub fn decrypt_legacy_apns_private_key(
    control_token: &[u8],
    encrypted_private_key: &str,
    key_id: &str,
    team_id: &str,
    topic: &str,
) -> Result<String, DbError> {
    let body = encrypted_private_key
        .strip_prefix(LEGACY_APNS_CIPHER_PREFIX)
        .ok_or_else(|| {
            DbError::Crypto("legacy APNs ciphertext missing 'enc:v1:' prefix".to_owned())
        })?;
    let aad = serde_json::to_vec(&json!(["global", key_id, team_id, topic]))?;
    decrypt_with_prefixes(LEGACY_APNS_KEY_PREFIXES, control_token, body, Some(&aad))
}

/// Encrypt a plaintext UTF-8 secret into BotSeat's standard base64 AES-256-GCM JSONB envelope.
pub fn encrypt_jsonb_secret(auth_secret: &[u8], plaintext: &str) -> Result<String, DbError> {
    let raw = encrypt_secret(auth_secret, plaintext.as_bytes())?;
    Ok(STANDARD.encode(raw))
}

/// Decrypt a BotSeat base64 AES-256-GCM JSONB secret envelope.
pub fn decrypt_jsonb_secret(auth_secret: &[u8], encoded: &str) -> Result<String, DbError> {
    let raw = STANDARD
        .decode(encoded.trim())
        .map_err(|e| DbError::Crypto(format!("invalid base64 jsonb secret: {e}")))?;
    let plain = decrypt_secret(auth_secret, &raw)?;
    String::from_utf8(plain)
        .map_err(|e| DbError::Crypto(format!("decrypted jsonb secret is not UTF-8: {e}")))
}

/// Verify or re-encrypt a single BotSeat base64 JSONB secret field in-place.
fn process_jsonb_secret_slot(
    obj: &mut Map<String, Value>,
    field: &str,
    source_secret: Option<&[u8]>,
    target_secret: &[u8],
) -> Result<usize, DbError> {
    let Some(encoded) = obj
        .get(field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
    else {
        return Ok(0);
    };

    let Ok(raw) = STANDARD.decode(encoded.trim()) else {
        // Leave non-base64 legacy/test placeholder untouched if not a BotSeat v1 envelope.
        return Ok(0);
    };
    if raw.len() < 1 + 12 + 16 || raw[0] != 1 {
        return Ok(0);
    }

    match source_secret {
        Some(src) => {
            let reenc = reencrypt_secret(src, target_secret, &raw)?;
            obj.insert(field.to_owned(), Value::String(STANDARD.encode(reenc)));
            Ok(1)
        }
        None => {
            let _ = decrypt_secret(target_secret, &raw)?;
            Ok(0)
        }
    }
}

/// Re-encrypt (or verify under same-key import) all BotSeat AES-256-GCM base64 secret fields
/// embedded inside `system_settings.value` JSONB for namespaces `voice`, `transcription`,
/// `web_tool_providers`, and `apns`.
pub fn process_system_setting_secrets(
    namespace: &str,
    value: &mut Value,
    source_secret: Option<&[u8]>,
    target_secret: &[u8],
) -> Result<usize, DbError> {
    let Some(root) = value.as_object_mut() else {
        return Ok(0);
    };
    let mut reencrypted = 0usize;
    match namespace {
        "voice" => {
            for block_key in ["volcengine", "deepgram", "gemini"] {
                if let Some(block) = root.get_mut(block_key).and_then(Value::as_object_mut) {
                    reencrypted += process_jsonb_secret_slot(
                        block,
                        "encryptedApiKey",
                        source_secret,
                        target_secret,
                    )?;
                }
            }
            for top_key in ["compatSttKeyEnc", "compatTtsKeyEnc"] {
                reencrypted +=
                    process_jsonb_secret_slot(root, top_key, source_secret, target_secret)?;
            }
        }
        "transcription" => {
            reencrypted +=
                process_jsonb_secret_slot(root, "encryptedApiKey", source_secret, target_secret)?;
        }
        "apns" => {
            for key in ["privateKeyEnc", "encryptedPrivateKey"] {
                reencrypted += process_jsonb_secret_slot(root, key, source_secret, target_secret)?;
            }
        }
        "push_route" => {
            reencrypted +=
                process_jsonb_secret_slot(root, "instanceTokenEnc", source_secret, target_secret)?;
        }
        "web_tool_providers" => {
            for (_k, v) in root.iter_mut() {
                if let Some(entry) = v.as_object_mut() {
                    reencrypted += process_jsonb_secret_slot(
                        entry,
                        "encryptedSecret",
                        source_secret,
                        target_secret,
                    )?;
                }
            }
        }
        _ => {}
    }
    Ok(reencrypted)
}

#[cfg(test)]
pub(crate) fn encrypt_node_gcm_for_test(
    prefix: &str,
    secret: &[u8],
    plaintext: &str,
    aad: Option<&[u8]>,
) -> String {
    use aes_gcm::aead::{OsRng, rand_core::RngCore};

    let key = derive_legacy_sha256_key(prefix, secret).unwrap();
    let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
    let mut iv = [0u8; 12];
    OsRng.fill_bytes(&mut iv);
    let nonce = Nonce::from_slice(&iv);
    let ct_and_tag = match aad {
        Some(a) => cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext.as_bytes(),
                    aad: a,
                },
            )
            .unwrap(),
        None => cipher.encrypt(nonce, plaintext.as_bytes()).unwrap(),
    };
    let split = ct_and_tag.len() - 16;
    let (ct, tag) = ct_and_tag.split_at(split);
    let mut wire = Vec::with_capacity(12 + 16 + ct.len());
    wire.extend_from_slice(&iv);
    wire.extend_from_slice(tag);
    wire.extend_from_slice(ct);
    STANDARD.encode(wire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decrypts_legacy_voice_transcription_and_apns_ciphertexts() {
        let auth_secret = b"0123456789abcdef0123456789abcdef";
        let control_token = b"fedcba9876543210fedcba9876543210";

        for &prefix in LEGACY_VOICE_KEY_PREFIXES {
            let voice_enc =
                encrypt_node_gcm_for_test(prefix, auth_secret, "volc-secret-key-99", None);
            assert_eq!(
                decrypt_legacy_voice_secret(auth_secret, &voice_enc).unwrap(),
                "volc-secret-key-99"
            );
            assert!(
                decrypt_legacy_voice_secret(b"wrong-secret-0123456789abcdef01", &voice_enc)
                    .is_err()
            );
        }

        for &prefix in LEGACY_TRANSCRIPTION_KEY_PREFIXES {
            let trans_enc =
                encrypt_node_gcm_for_test(prefix, auth_secret, "sk-transcribe-123", None);
            assert_eq!(
                decrypt_legacy_transcription_secret(auth_secret, &trans_enc).unwrap(),
                "sk-transcribe-123"
            );
        }

        let aad = serde_json::to_vec(&json!([
            "global",
            "KEYID12345",
            "TEAMID6789",
            "dev.botseat.ios"
        ]))
        .unwrap();
        for &prefix in LEGACY_APNS_KEY_PREFIXES {
            let apns_body = encrypt_node_gcm_for_test(
                prefix,
                control_token,
                "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
                Some(&aad),
            );
            let apns_enc = format!("enc:v1:{apns_body}");
            assert_eq!(
                decrypt_legacy_apns_private_key(
                    control_token,
                    &apns_enc,
                    "KEYID12345",
                    "TEAMID6789",
                    "dev.botseat.ios",
                )
                .unwrap(),
                "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----"
            );
            // Wrong AAD must fail authentication.
            assert!(
                decrypt_legacy_apns_private_key(
                    control_token,
                    &apns_enc,
                    "WRONGKEYID",
                    "TEAMID6789",
                    "dev.botseat.ios",
                )
                .is_err()
            );
        }
    }

    #[test]
    fn reencrypts_system_setting_jsonb_secrets_across_keys() {
        let src = b"source-auth-secret-0000000000000001";
        let dst = b"target-auth-secret-0000000000000002";

        let mut voice = json!({
            "enabled": true,
            "volcengine": {
                "encryptedApiKey": encrypt_jsonb_secret(src, "volc-1").unwrap()
            },
            "gemini": {
                "encryptedApiKey": encrypt_jsonb_secret(src, "gem-2").unwrap()
            },
            "compatSttKeyEnc": encrypt_jsonb_secret(src, "stt-3").unwrap(),
            "compatTtsKeyEnc": null
        });
        let count = process_system_setting_secrets("voice", &mut voice, Some(src), dst).unwrap();
        assert_eq!(count, 3);
        assert_eq!(
            decrypt_jsonb_secret(
                dst,
                voice["volcengine"]["encryptedApiKey"].as_str().unwrap()
            )
            .unwrap(),
            "volc-1"
        );
        assert_eq!(
            decrypt_jsonb_secret(dst, voice["gemini"]["encryptedApiKey"].as_str().unwrap())
                .unwrap(),
            "gem-2"
        );
        assert_eq!(
            decrypt_jsonb_secret(dst, voice["compatSttKeyEnc"].as_str().unwrap()).unwrap(),
            "stt-3"
        );

        let mut web = json!({
            "search:tavily": {
                "encryptedSecret": encrypt_jsonb_secret(src, "tvly-key").unwrap(),
                "secretFingerprint": "fp"
            }
        });
        let wcount =
            process_system_setting_secrets("web_tool_providers", &mut web, Some(src), dst).unwrap();
        assert_eq!(wcount, 1);
        assert_eq!(
            decrypt_jsonb_secret(
                dst,
                web["search:tavily"]["encryptedSecret"].as_str().unwrap()
            )
            .unwrap(),
            "tvly-key"
        );
    }
}
