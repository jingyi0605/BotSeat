//! Partition-scoped AES-256-GCM encryption with HKDF-SHA256 key derivation and random 96-bit nonces.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use rand::RngCore;
use sha2::Sha256;

use crate::error::MobileError;

const FORMAT_VERSION_V1: u8 = 1;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

/// Cryptographic envelope bound to a single storage scope (global meta or one space partition).
#[derive(Clone)]
pub struct PartitionCipher {
    key: [u8; KEY_LEN],
}

impl std::fmt::Debug for PartitionCipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PartitionCipher")
            .field("key", &"[REDACTED]")
            .finish()
    }
}

impl PartitionCipher {
    /// Derive a domain-separated 32-byte AES-256-GCM key from the hardware-wrapped 32-byte master key.
    pub fn derive(master_key: &[u8], scope: &str) -> Result<Self, MobileError> {
        if master_key.len() != KEY_LEN {
            return Err(MobileError::security(
                "invalid_master_key_length",
                "硬件主密钥长度必须为 32 字节。",
                format!(
                    "Master key must be exactly 32 bytes, got {}",
                    master_key.len()
                ),
            ));
        }
        if master_key.iter().all(|&b| b == 0) {
            return Err(MobileError::security(
                "invalid_master_key_zero",
                "硬件主密钥不得为全零。",
                "Master key must not be all zeros",
            ));
        }
        let hk = Hkdf::<Sha256>::new(Some(b"botseat:mobile:storage:salt:v1"), master_key);
        let info = format!("botseat:mobile:storage:scope:v1:{scope}");
        let mut okm = [0u8; KEY_LEN];
        hk.expand(info.as_bytes(), &mut okm).map_err(|_| {
            MobileError::security(
                "hkdf_expand_failed",
                "派生分区密钥失败。",
                "HKDF key expansion failed",
            )
        })?;
        Ok(Self { key: okm })
    }

    /// Encrypt `plaintext` with a fresh random 96-bit nonce and AAD bound to `(table, key)`.
    pub fn encrypt(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, MobileError> {
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| {
            MobileError::security(
                "cipher_init_failed",
                "初始化加密引擎失败。",
                "Failed to initialize AES-256-GCM cipher",
            )
        })?;
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rand::rng().fill_bytes(&mut nonce_bytes);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ct = cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| {
                MobileError::security(
                    "encrypt_failed",
                    "本地数据加密失败。",
                    "AES-256-GCM encryption failed",
                )
            })?;
        let mut out = Vec::with_capacity(1 + NONCE_LEN + ct.len());
        out.push(FORMAT_VERSION_V1);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Decrypt ciphertext produced by [`Self::encrypt`], validating version, nonce, tag, and AAD.
    pub fn decrypt(&self, aad: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, MobileError> {
        if ciphertext.len() < 1 + NONCE_LEN + 16 {
            return Err(MobileError::security(
                "decrypt_truncated",
                "密文数据损坏或被截断。",
                "Ciphertext is truncated or malformed",
            ));
        }
        if ciphertext[0] != FORMAT_VERSION_V1 {
            return Err(MobileError::security(
                "decrypt_unknown_version",
                "不支持的本地密文版本。",
                format!("Unsupported ciphertext version {}", ciphertext[0]),
            ));
        }
        let nonce = Nonce::from_slice(&ciphertext[1..1 + NONCE_LEN]);
        let body = &ciphertext[1 + NONCE_LEN..];
        let cipher = Aes256Gcm::new_from_slice(&self.key).map_err(|_| {
            MobileError::security(
                "cipher_init_failed",
                "初始化解密引擎失败。",
                "Failed to initialize AES-256-GCM cipher",
            )
        })?;
        cipher
            .decrypt(nonce, Payload { msg: body, aad })
            .map_err(|_| {
                MobileError::security(
                    "decrypt_auth_failed",
                    "本地加密数据校验失败，可能密钥不匹配或数据被篡改。",
                    "AES-256-GCM authentication failed",
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_nonce_and_aad_isolation_enforced() {
        let master = [0x42u8; 32];
        let c1 = PartitionCipher::derive(&master, "partition-a").unwrap();
        let c2 = PartitionCipher::derive(&master, "partition-b").unwrap();

        let ct1 = c1.encrypt(b"secure_kv:token", b"top-secret-token").unwrap();
        let ct2 = c1.encrypt(b"secure_kv:token", b"top-secret-token").unwrap();
        // Random 96-bit nonce ensures distinct ciphertexts for identical plaintexts
        assert_ne!(ct1, ct2);
        assert_eq!(
            c1.decrypt(b"secure_kv:token", &ct1).unwrap(),
            b"top-secret-token"
        );
        // Wrong AAD fails authentication
        assert!(c1.decrypt(b"secure_kv:other", &ct1).is_err());
        // Wrong partition key fails authentication
        assert!(c2.decrypt(b"secure_kv:token", &ct1).is_err());
    }
}
