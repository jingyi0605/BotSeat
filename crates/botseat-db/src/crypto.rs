//! Column-level AES-256-GCM encryption (HKDF-SHA256 DEK) and legacy better-auth scrypt -> Argon2id upgrade.

use aes_gcm::aead::{Aead, KeyInit, OsRng, rand_core::RngCore};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use botseat_core::enums::PasswordAlgo;
use botseat_core::ids::sha256_hex;
use hkdf::Hkdf;
use scrypt::{Params as ScryptParams, Scrypt, scrypt as raw_scrypt};
use sha2::Sha256;
use unicode_normalization::UnicodeNormalization;

use crate::error::DbError;

const DEK_HKDF_SALT: &[u8] = b"botseat-db-dek-v1";
const DEK_HKDF_INFO: &[u8] = b"botseat.aes256gcm.column";
const CIPHERTEXT_VERSION_V1: u8 = 1;
const NONCE_LEN: usize = 12;

/// Legacy `better-auth 1.7.2` scrypt parameters: N = 16384 (log_n = 14), r = 16, p = 1, dkLen = 64.
const LEGACY_SCRYPT_LOG_N: u8 = 14;
const LEGACY_SCRYPT_R: u32 = 16;
const LEGACY_SCRYPT_P: u32 = 1;
const LEGACY_SCRYPT_DK_LEN: usize = 64;

/// Derive a 256-bit Data Encryption Key (DEK) from `BOTSEAT_AUTH_SECRET` via HKDF-SHA256.
pub fn derive_dek(auth_secret: &[u8]) -> Result<[u8; 32], DbError> {
    if auth_secret.is_empty() {
        return Err(DbError::Crypto(
            "BOTSEAT_AUTH_SECRET must not be empty".to_owned(),
        ));
    }
    let hk = Hkdf::<Sha256>::new(Some(DEK_HKDF_SALT), auth_secret);
    let mut dek = [0u8; 32];
    hk.expand(DEK_HKDF_INFO, &mut dek)
        .map_err(|e| DbError::Crypto(format!("HKDF expansion failed: {e}")))?;
    Ok(dek)
}

/// Stable fingerprint of the derived encryption key (safe to store in `manifest.json`).
pub fn encryption_key_fingerprint(auth_secret: &[u8]) -> Result<String, DbError> {
    let dek = derive_dek(auth_secret)?;
    let mut material = Vec::with_capacity(48);
    material.extend_from_slice(b"botseat-dek-fp-v1:");
    material.extend_from_slice(&dek);
    Ok(sha256_hex(&material))
}

/// Encrypt sensitive column bytes using AES-256-GCM with an HKDF-derived DEK.
/// Wire format: `[version=1 (1 byte)][nonce (12 bytes)][ciphertext + 16-byte tag]`.
pub fn encrypt_secret(auth_secret: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, DbError> {
    let dek = derive_dek(auth_secret)?;
    let cipher = Aes256Gcm::new_from_slice(&dek)
        .map_err(|e| DbError::Crypto(format!("invalid AES-256-GCM key: {e}")))?;

    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|e| DbError::Crypto(format!("AES-256-GCM encryption failed: {e}")))?;

    let mut out = Vec::with_capacity(1 + NONCE_LEN + ciphertext.len());
    out.push(CIPHERTEXT_VERSION_V1);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Decrypt sensitive column bytes previously produced by `encrypt_secret`.
pub fn decrypt_secret(auth_secret: &[u8], blob: &[u8]) -> Result<Vec<u8>, DbError> {
    if blob.len() < 1 + NONCE_LEN + 16 {
        return Err(DbError::Crypto("encrypted payload is truncated".to_owned()));
    }
    if blob[0] != CIPHERTEXT_VERSION_V1 {
        return Err(DbError::Crypto(format!(
            "unsupported ciphertext version {}",
            blob[0]
        )));
    }
    let dek = derive_dek(auth_secret)?;
    let cipher = Aes256Gcm::new_from_slice(&dek)
        .map_err(|e| DbError::Crypto(format!("invalid AES-256-GCM key: {e}")))?;
    let nonce = Nonce::from_slice(&blob[1..1 + NONCE_LEN]);
    let plaintext = cipher.decrypt(nonce, &blob[1 + NONCE_LEN..]).map_err(|_| {
        DbError::Crypto(
            "AES-256-GCM decryption failed (wrong secret or tampered ciphertext)".to_owned(),
        )
    })?;
    Ok(plaintext)
}

/// Decrypt a secret column using `source_secret` and re-encrypt it under `target_secret`.
pub fn reencrypt_secret(
    source_secret: &[u8],
    target_secret: &[u8],
    blob: &[u8],
) -> Result<Vec<u8>, DbError> {
    let plaintext = decrypt_secret(source_secret, blob)?;
    encrypt_secret(target_secret, &plaintext)
}

/// Result of password verification, carrying a fresh Argon2id hash when a legacy scrypt password upgrades.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordVerification {
    pub valid: bool,
    pub upgraded_argon2id_hash: Option<String>,
}

/// Hash a new password using Argon2id.
pub fn hash_password_argon2id(password: &str) -> Result<String, DbError> {
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| DbError::Password(format!("Argon2id hashing failed: {e}")))?;
    Ok(hash.to_string())
}

/// Hash a password using legacy `better-auth 1.7.2` scrypt format:
/// `<32-char-salt-hex>:<128-char-dk-hex>`, using NFKC-normalized password bytes,
/// raw UTF-8 salt string bytes, `N = 16384 (log_n = 14)`, `r = 16`, `p = 1`, `dkLen = 64`.
pub fn hash_password_legacy_scrypt(password: &str) -> Result<String, DbError> {
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    let salt_hex = hex::encode(salt);
    let normalized: String = password.nfkc().collect();
    let params = ScryptParams::new(
        LEGACY_SCRYPT_LOG_N,
        LEGACY_SCRYPT_R,
        LEGACY_SCRYPT_P,
        LEGACY_SCRYPT_DK_LEN,
    )
    .map_err(|e| DbError::Password(format!("invalid scrypt params: {e}")))?;
    let mut output = [0u8; LEGACY_SCRYPT_DK_LEN];
    raw_scrypt(
        normalized.as_bytes(),
        salt_hex.as_bytes(),
        &params,
        &mut output,
    )
    .map_err(|e| DbError::Password(format!("scrypt derivation failed: {e}")))?;
    Ok(format!("{salt_hex}:{}", hex::encode(output)))
}

/// Verify a password against stored hash & algorithm.
/// Supports `argon2id` as well as legacy `better-auth 1.7.2` `scrypt` (`<salt_hex>:<dk_hex>` with
/// NFKC normalization, raw UTF-8 salt bytes, `N=16384, r=16, p=1, dkLen=64`) and PHC `$scrypt$...`.
/// When a legacy `scrypt` password verifies successfully, transparently returns a fresh `Argon2id` hash.
pub fn verify_and_maybe_upgrade_password(
    password: &str,
    stored_hash: &str,
    stored_algo: PasswordAlgo,
) -> Result<PasswordVerification, DbError> {
    match stored_algo {
        PasswordAlgo::Argon2id => {
            let parsed = PasswordHash::new(stored_hash)
                .map_err(|e| DbError::Password(format!("invalid Argon2id PHC string: {e}")))?;
            let valid = Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok();
            Ok(PasswordVerification {
                valid,
                upgraded_argon2id_hash: None,
            })
        }
        PasswordAlgo::Scrypt => {
            let valid = verify_legacy_scrypt(password, stored_hash)?;
            if valid {
                let upgraded = hash_password_argon2id(password)?;
                Ok(PasswordVerification {
                    valid: true,
                    upgraded_argon2id_hash: Some(upgraded),
                })
            } else {
                Ok(PasswordVerification {
                    valid: false,
                    upgraded_argon2id_hash: None,
                })
            }
        }
    }
}

fn verify_legacy_scrypt(password: &str, stored_hash: &str) -> Result<bool, DbError> {
    if stored_hash.starts_with("$scrypt$") {
        let parsed = PasswordHash::new(stored_hash)
            .map_err(|e| DbError::Password(format!("invalid scrypt PHC string: {e}")))?;
        return Ok(Scrypt.verify_password(password.as_bytes(), &parsed).is_ok());
    }

    let Some((salt_str, expected_hex)) = stored_hash.split_once(':') else {
        return Err(DbError::Password(
            "unrecognized legacy scrypt hash format".to_owned(),
        ));
    };
    let expected = hex::decode(expected_hex)
        .map_err(|e| DbError::Password(format!("invalid scrypt hex digest: {e}")))?;
    let normalized: String = password.nfkc().collect();
    let params = ScryptParams::new(
        LEGACY_SCRYPT_LOG_N,
        LEGACY_SCRYPT_R,
        LEGACY_SCRYPT_P,
        expected.len(),
    )
    .map_err(|e| DbError::Password(format!("invalid scrypt params: {e}")))?;
    let mut derived = vec![0u8; expected.len()];
    raw_scrypt(
        normalized.as_bytes(),
        salt_str.as_bytes(),
        &params,
        &mut derived,
    )
    .map_err(|e| DbError::Password(format!("scrypt derivation failed: {e}")))?;
    Ok(constant_time_eq(&derived, &expected))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden vector produced by legacy `better-auth 1.7.2` (N=16384, r=16, p=1, dkLen=64, NFKC).
    const BETTER_AUTH_GOLDEN_HASH: &str = "3027f4d0b85f684c6d4ab1d8f15d9aa0:9025b1150846d023d69cc52d634469567d237c2a9b308e3ac907bcc03133e515c74df22e495b6ffe6b0953b31b290b41bf2848b27e2edae0b681d56fcaf4e53c";

    #[test]
    fn encrypt_decrypt_and_reencrypt_round_trip() {
        let secret_a = b"old-auth-secret-material-001";
        let secret_b = b"new-auth-secret-material-002";
        let plain = b"sk-live-secret-provider-key";

        let enc = encrypt_secret(secret_a, plain).unwrap();
        assert_ne!(enc.as_slice(), plain);
        assert_eq!(decrypt_secret(secret_a, &enc).unwrap(), plain);
        assert!(decrypt_secret(secret_b, &enc).is_err());

        let reenc = reencrypt_secret(secret_a, secret_b, &enc).unwrap();
        assert_eq!(decrypt_secret(secret_b, &reenc).unwrap(), plain);
        assert!(decrypt_secret(secret_a, &reenc).is_err());
    }

    #[test]
    fn verifies_better_auth_golden_scrypt_vector_composed_and_decomposed_nfkc() {
        // Composed UTF-8 form ("é" = U+00E9)
        let ok_composed = verify_and_maybe_upgrade_password(
            "LegacyPass_2026!é",
            BETTER_AUTH_GOLDEN_HASH,
            PasswordAlgo::Scrypt,
        )
        .unwrap();
        assert!(ok_composed.valid);
        let upgraded = ok_composed
            .upgraded_argon2id_hash
            .expect("must upgrade legacy scrypt to argon2id");
        assert!(upgraded.starts_with("$argon2id$"));

        // Decomposed UTF-8 form ("e" + U+0301 combining acute accent) -> NFKC matches!
        let ok_decomposed = verify_and_maybe_upgrade_password(
            "LegacyPass_2026!e\u{0301}",
            BETTER_AUTH_GOLDEN_HASH,
            PasswordAlgo::Scrypt,
        )
        .unwrap();
        assert!(ok_decomposed.valid);
        assert!(ok_decomposed.upgraded_argon2id_hash.is_some());

        // Wrong password must be rejected
        let wrong = verify_and_maybe_upgrade_password(
            "LegacyPass_2026!e",
            BETTER_AUTH_GOLDEN_HASH,
            PasswordAlgo::Scrypt,
        )
        .unwrap();
        assert!(!wrong.valid);
        assert!(wrong.upgraded_argon2id_hash.is_none());

        // Upgraded Argon2id hash verifies cleanly without another upgrade
        let ok_v2 = verify_and_maybe_upgrade_password(
            "LegacyPass_2026!é",
            &upgraded,
            PasswordAlgo::Argon2id,
        )
        .unwrap();
        assert!(ok_v2.valid);
        assert!(ok_v2.upgraded_argon2id_hash.is_none());
    }

    #[test]
    fn generates_and_verifies_legacy_scrypt_round_trip() {
        let generated = hash_password_legacy_scrypt("MyStr0ngPass!é").unwrap();
        let ok = verify_and_maybe_upgrade_password(
            "MyStr0ngPass!e\u{0301}",
            &generated,
            PasswordAlgo::Scrypt,
        )
        .unwrap();
        assert!(ok.valid);
        assert!(ok.upgraded_argon2id_hash.is_some());
    }
}
