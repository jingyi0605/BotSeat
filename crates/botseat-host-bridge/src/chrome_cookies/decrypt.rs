//! Pure Rust cross-platform Chrome cookie cryptographic decryption (`FP-095`):
//! - macOS: PBKDF2-HMAC-SHA1 (`"saltysalt"`, 1003 iterations, 16B key) + AES-128-CBC (`v10`, IV = 16x 0x20)
//! - Windows: AES-256-GCM (`v10`/`v11`, 12B nonce + ciphertext + 16B tag); `v20` -> `ChromeCookieEncryptionUnsupported`
//! - Linux: PBKDF2-HMAC-SHA1 (`"saltysalt"`, 1 iteration, 16B key) + AES-128-CBC (`v10`/`v11`)
//! - Chrome DB `version >= 24`: constant-time verification of `plaintext[..32] == SHA-256(host_key)`
//! - All secret keys & passphrases wrapped in `zeroize::Zeroizing` for guaranteed zero memory residue.

use aes::Aes128;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit, generic_array::GenericArray};
use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, Nonce};
use botseat_core::host_bridge::{ChromeCookieErrorClass, HostPlatform};
use hmac::Hmac;
use pbkdf2::pbkdf2;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

const CHROME_PBKDF2_SALT: &[u8] = b"saltysalt";
const MACOS_PBKDF2_ITERS: u32 = 1003;
const LINUX_PBKDF2_ITERS: u32 = 1;
const CBC_IV_SPACE: [u8; 16] = [0x20; 16];

#[derive(Debug, Clone)]
pub struct CookieDecryptError {
    pub class: ChromeCookieErrorClass,
    pub message: String,
}

impl CookieDecryptError {
    pub fn unsupported(msg: impl Into<String>) -> Self {
        Self {
            class: ChromeCookieErrorClass::ChromeCookieEncryptionUnsupported,
            message: msg.into(),
        }
    }

    pub fn import_err(msg: impl Into<String>) -> Self {
        Self {
            class: ChromeCookieErrorClass::ChromeCookieImportError,
            message: msg.into(),
        }
    }
}

/// Derive a 16-byte AES-128 key for macOS (`1003` rounds) or Linux (`1` round) into a `Zeroizing` buffer.
pub fn derive_chrome_cbc_key(
    passphrase: &[u8],
    platform: HostPlatform,
) -> Result<Zeroizing<[u8; 16]>, CookieDecryptError> {
    let iters = match platform {
        HostPlatform::Macos => MACOS_PBKDF2_ITERS,
        HostPlatform::Linux => LINUX_PBKDF2_ITERS,
        HostPlatform::Windows => {
            return Err(CookieDecryptError::import_err(
                "Windows uses DPAPI AES-256-GCM master key, not PBKDF2",
            ));
        }
    };
    let mut key = Zeroizing::new([0u8; 16]);
    pbkdf2::<Hmac<Sha1>>(passphrase, CHROME_PBKDF2_SALT, iters, key.as_mut())
        .map_err(|e| CookieDecryptError::import_err(format!("PBKDF2 derivation failed: {e}")))?;
    Ok(key)
}

/// Platform-resolved zeroizing Chrome cookie decryption key material.
pub enum ChromeDecryptionKey {
    /// macOS / Linux AES-128-CBC 16-byte derived key.
    Aes128Cbc(Zeroizing<[u8; 16]>),
    /// Windows DPAPI-unprotected 32-byte AES-256-GCM master key.
    Aes256Gcm(Zeroizing<[u8; 32]>),
}

/// Decrypt a Chrome `encrypted_value` column and verify `host_key` SHA-256 prefix when `db_version >= 24`.
pub fn decrypt_chrome_cookie_value(
    encrypted_value: &[u8],
    plain_value: &str,
    host_key: &str,
    db_version: i64,
    key: &ChromeDecryptionKey,
) -> Result<String, CookieDecryptError> {
    if encrypted_value.is_empty() {
        return Ok(plain_value.to_owned());
    }
    if encrypted_value.len() < 3 {
        return Err(CookieDecryptError::import_err(
            "Encrypted cookie payload shorter than 3-byte version prefix",
        ));
    }

    let prefix = &encrypted_value[..3];
    if prefix == b"v20" {
        return Err(CookieDecryptError::unsupported(
            "Chrome v20 App-Bound Encryption is unsupported without privilege escalation; please sign in inside the virtual computer browser",
        ));
    }

    let ciphertext = &encrypted_value[3..];
    let plaintext: Zeroizing<Vec<u8>> = match key {
        ChromeDecryptionKey::Aes128Cbc(k) => {
            if prefix != b"v10" && prefix != b"v11" {
                return Err(CookieDecryptError::unsupported(format!(
                    "Unsupported Chrome CBC cookie prefix '{}'",
                    String::from_utf8_lossy(prefix)
                )));
            }
            Zeroizing::new(aes_128_cbc_decrypt_pkcs7(k, &CBC_IV_SPACE, ciphertext)?)
        }
        ChromeDecryptionKey::Aes256Gcm(k) => {
            if prefix != b"v10" && prefix != b"v11" {
                return Err(CookieDecryptError::unsupported(format!(
                    "Unsupported Chrome GCM cookie prefix '{}'",
                    String::from_utf8_lossy(prefix)
                )));
            }
            if ciphertext.len() < 12 + 16 {
                return Err(CookieDecryptError::import_err(
                    "Windows AES-256-GCM cookie payload shorter than nonce + tag",
                ));
            }
            let cipher = Aes256Gcm::new_from_slice(k.as_ref())
                .map_err(|e| CookieDecryptError::import_err(format!("Invalid AES-256 key: {e}")))?;
            let nonce = Nonce::from_slice(&ciphertext[..12]);
            let dec = cipher.decrypt(nonce, &ciphertext[12..]).map_err(|_| {
                CookieDecryptError::import_err("AES-256-GCM authentication tag verification failed")
            })?;
            Zeroizing::new(dec)
        }
    };

    let value_slice: &[u8] = if db_version >= 24 {
        if plaintext.len() < 32 {
            return Err(CookieDecryptError::import_err(
                "Chrome DB v24+ decrypted payload shorter than 32-byte domain hash prefix",
            ));
        }
        let expected_hash = Sha256::digest(host_key.as_bytes());
        let matches: bool = plaintext[..32].ct_eq(expected_hash.as_slice()).into();
        if !matches {
            return Err(CookieDecryptError::import_err(
                "Chrome DB v24+ SHA-256(host_key) domain hash mismatch",
            ));
        }
        &plaintext[32..]
    } else {
        plaintext.as_slice()
    };

    String::from_utf8(value_slice.to_vec())
        .map_err(|_| CookieDecryptError::import_err("Decrypted cookie value is not valid UTF-8"))
}

/// Pure Rust AES-128-CBC decryption with constant-time-checked PKCS#7 unpadding.
pub fn aes_128_cbc_decrypt_pkcs7(
    key: &[u8; 16],
    iv: &[u8; 16],
    ciphertext: &[u8],
) -> Result<Vec<u8>, CookieDecryptError> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        return Err(CookieDecryptError::import_err(
            "AES-128-CBC ciphertext must be a non-empty multiple of 16 bytes",
        ));
    }
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev_block = *iv;

    for chunk in ciphertext.chunks_exact(16) {
        let mut block = GenericArray::clone_from_slice(chunk);
        cipher.decrypt_block(&mut block);
        for i in 0..16 {
            out.push(block[i] ^ prev_block[i]);
        }
        prev_block.copy_from_slice(chunk);
    }

    let pad = *out.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || pad > out.len() {
        return Err(CookieDecryptError::import_err("Invalid PKCS#7 padding"));
    }
    let mut valid_mask = 0u8;
    for &b in &out[out.len() - pad..] {
        valid_mask |= b ^ (pad as u8);
    }
    if valid_mask != 0 {
        return Err(CookieDecryptError::import_err("Invalid PKCS#7 padding"));
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

/// Pure Rust AES-128-CBC encryption with PKCS#7 padding (useful for tests and round-trip checks).
pub fn aes_128_cbc_encrypt_pkcs7(key: &[u8; 16], iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let pad = 16 - (plaintext.len() % 16);
    let mut padded = Vec::with_capacity(plaintext.len() + pad);
    padded.extend_from_slice(plaintext);
    padded.resize(plaintext.len() + pad, pad as u8);

    let mut out = Vec::with_capacity(padded.len());
    let mut prev_block = *iv;
    for chunk in padded.chunks_exact(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev_block[i];
        }
        let mut ga = GenericArray::clone_from_slice(&block);
        cipher.encrypt_block(&mut ga);
        out.extend_from_slice(&ga);
        prev_block.copy_from_slice(&ga);
    }
    out
}

/// Helper to construct a synthetic Chrome `v10` macOS/Linux encrypted blob (with optional v24 hash prefix).
pub fn encrypt_test_chrome_cbc_cookie(
    passphrase: &[u8],
    platform: HostPlatform,
    host_key: &str,
    value: &str,
    db_version: i64,
) -> Vec<u8> {
    let key = derive_chrome_cbc_key(passphrase, platform).expect("derive test key");
    let mut plain = Vec::new();
    if db_version >= 24 {
        plain.extend_from_slice(&Sha256::digest(host_key.as_bytes()));
    }
    plain.extend_from_slice(value.as_bytes());
    let ct = aes_128_cbc_encrypt_pkcs7(&key, &CBC_IV_SPACE, &plain);
    let mut blob = Vec::with_capacity(3 + ct.len());
    blob.extend_from_slice(b"v10");
    blob.extend_from_slice(&ct);
    blob
}

/// Helper to construct a synthetic Windows Chrome `v10` AES-256-GCM encrypted blob.
pub fn encrypt_test_chrome_gcm_cookie(
    master_key: &[u8; 32],
    nonce: &[u8; 12],
    host_key: &str,
    value: &str,
    db_version: i64,
) -> Vec<u8> {
    let cipher = Aes256Gcm::new_from_slice(master_key).expect("valid 32B key");
    let mut plain = Vec::new();
    if db_version >= 24 {
        plain.extend_from_slice(&Sha256::digest(host_key.as_bytes()));
    }
    plain.extend_from_slice(value.as_bytes());
    let ct = cipher
        .encrypt(Nonce::from_slice(nonce), plain.as_slice())
        .expect("encrypt gcm");
    let mut blob = Vec::with_capacity(3 + 12 + ct.len());
    blob.extend_from_slice(b"v10");
    blob.extend_from_slice(nonce);
    blob.extend_from_slice(&ct);
    blob
}
