//! Pure-Rust Bitwarden / Vaultwarden HTTP API & Cryptography client (`Spec 010.4`, `FP-074`).
//!
//! Implements the official Bitwarden encryption & API protocol with zero external CLI runtime:
//! - Personal API Key OAuth2 token exchange (`/identity/connect/token`, fallback `/identity/accounts/prelogin`)
//! - Master key KDF: PBKDF2-HMAC-SHA256 (`Kdf = 0`) and Argon2id (`Kdf = 1`) on blocking pool
//! - Key stretching via RFC 5869 HKDF-Expand (`enc` / `mac`)
//! - EncString decryption: Type 2 (`AesCbc256_HmacSha256_B64`) and Type 0 (`AesCbc256_B64`),
//!   including per-cipher symmetric keys and constant-time MAC & PKCS#7 verification
//! - RFC 6238 TOTP code generation (raw Base32, `otpauth://totp/...`, `steam://...`)
//! - Live `/api/sync` read-only metadata search (NEVER returning secrets) & connection verification

use std::num::NonZeroU32;
use std::sync::atomic::{Ordering, compiler_fence};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aes::Aes256;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit, generic_array::GenericArray};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use botseat_core::CoreError;
use hkdf::Hkdf;
use rand::RngCore as _;
use ring::{hmac, pbkdf2};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;

use crate::redactor::redact_text;
use crate::url_guard::{validate_bitwarden_server_origin, validate_self_hosted_endpoint};

const MAX_PBKDF2_ITERATIONS: u32 = 5_000_000;
const MAX_ARGON2_MEMORY_MB: u32 = 1024;
const MAX_ARGON2_ITERATIONS: u32 = 64;
const MAX_ARGON2_PARALLELISM: u32 = 16;
const MAX_SEARCH_RESULTS: usize = 100;
const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

async fn read_bounded_json(
    mut resp: reqwest::Response,
    err_code: &'static str,
    label: &str,
) -> Result<Value, CoreError> {
    if let Some(len) = resp.content_length()
        && len > MAX_HTTP_RESPONSE_BYTES as u64
    {
        return Err(CoreError::unavailable(
            err_code,
            format!("{label} response exceeded 8 MiB safety limit"),
        ));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| {
        CoreError::unavailable(err_code, format!("Failed reading {label} body: {e}"))
    })? {
        if buf.len() + chunk.len() > MAX_HTTP_RESPONSE_BYTES {
            return Err(CoreError::unavailable(
                err_code,
                format!("{label} response exceeded 8 MiB safety limit"),
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&buf)
        .map_err(|e| CoreError::unavailable(err_code, format!("Invalid {label} JSON: {e}")))
}

/// Wipe a byte slice using volatile writes so sensitive key material is cleared on drop.
fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid mutable reference to an initialized byte.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

/// Wipe a `String`'s UTF-8 buffer using volatile writes before clearing its length.
pub fn zeroize_string(s: &mut String) {
    // SAFETY: writing zero bytes (`0x00`, valid ASCII UTF-8) across the initialized buffer
    // preserves UTF-8 validity, and `clear()` resets len to 0 afterwards.
    let bytes = unsafe { s.as_bytes_mut() };
    zeroize_bytes(bytes);
    s.clear();
}

/// 64-byte Bitwarden symmetric key pair (`enc_key`, optional `mac_key`) zeroed on drop.
#[derive(Clone)]
pub struct SymmetricKey {
    pub enc_key: [u8; 32],
    pub mac_key: Option<[u8; 32]>,
}

impl Drop for SymmetricKey {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.enc_key);
        if let Some(ref mut mac) = self.mac_key {
            zeroize_bytes(mac);
        }
    }
}

impl std::fmt::Debug for SymmetricKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SymmetricKey")
            .field("enc_key", &"[REDACTED]")
            .field("has_mac", &self.mac_key.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitwardenKdfParams {
    Pbkdf2Sha256 {
        iterations: u32,
    },
    Argon2id {
        iterations: u32,
        memory_mb: u32,
        parallelism: u32,
    },
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitwardenVaultConfig {
    pub server_url: String,
    pub email: String,
    pub client_id: String,
    pub client_secret: String,
    pub master_password: String,
    /// Allow loopback/LAN HTTP only for local testing (production strictly enforces HTTPS origin).
    #[serde(default)]
    pub allow_local_test_http: bool,
}

impl Drop for BitwardenVaultConfig {
    fn drop(&mut self) {
        zeroize_string(&mut self.client_secret);
        zeroize_string(&mut self.master_password);
    }
}

impl std::fmt::Debug for BitwardenVaultConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BitwardenVaultConfig")
            .field("server_url", &self.server_url)
            .field("email", &self.email)
            .field("client_id", &self.client_id)
            .field("client_secret", &"[REDACTED]")
            .field("master_password", &"[REDACTED]")
            .field("allow_local_test_http", &self.allow_local_test_http)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitwardenLoginItemMeta {
    pub item_id: String,
    pub title: String,
    pub uris: Vec<String>,
    pub hostnames: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BitwardenVerifyResult {
    pub email: String,
    pub login_count: usize,
}

#[derive(Clone, PartialEq, Eq)]
pub struct BitwardenFetchedCredential {
    pub item_id: String,
    pub field: String,
    pub value: String,
}

impl Drop for BitwardenFetchedCredential {
    fn drop(&mut self) {
        zeroize_string(&mut self.value);
    }
}

impl std::fmt::Debug for BitwardenFetchedCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BitwardenFetchedCredential")
            .field("item_id", &self.item_id)
            .field("field", &self.field)
            .field("value", &"[REDACTED]")
            .finish()
    }
}

// =============================================================================
// Pure-Rust Bitwarden KDF, HKDF-Expand, AES-256-CBC + HMAC-SHA256, and TOTP
// =============================================================================

/// Derive the 32-byte Bitwarden master key from `(master_password, email, kdf_params)`.
pub fn derive_master_key(
    master_password: &str,
    email: &str,
    kdf: BitwardenKdfParams,
) -> Result<[u8; 32], CoreError> {
    let salt_email = email.trim().to_ascii_lowercase();
    let mut out = [0u8; 32];
    match kdf {
        BitwardenKdfParams::Pbkdf2Sha256 { iterations } => {
            if iterations == 0 || iterations > MAX_PBKDF2_ITERATIONS {
                return Err(CoreError::validation(
                    "bitwarden_invalid_kdf",
                    format!("Unsupported PBKDF2 iteration count: {iterations}"),
                ));
            }
            let iters = NonZeroU32::new(iterations).expect("non-zero iterations checked above");
            pbkdf2::derive(
                pbkdf2::PBKDF2_HMAC_SHA256,
                iters,
                salt_email.as_bytes(),
                master_password.as_bytes(),
                &mut out,
            );
            Ok(out)
        }
        BitwardenKdfParams::Argon2id {
            iterations,
            memory_mb,
            parallelism,
        } => {
            if iterations == 0
                || iterations > MAX_ARGON2_ITERATIONS
                || memory_mb == 0
                || memory_mb > MAX_ARGON2_MEMORY_MB
                || parallelism == 0
                || parallelism > MAX_ARGON2_PARALLELISM
            {
                return Err(CoreError::validation(
                    "bitwarden_invalid_kdf",
                    format!(
                        "Unsupported Argon2id parameters: iterations={iterations}, memory_mb={memory_mb}, parallelism={parallelism}"
                    ),
                ));
            }
            let salt_hash = Sha256::digest(salt_email.as_bytes());
            let m_cost_kib = memory_mb.saturating_mul(1024);
            let params =
                Params::new(m_cost_kib, iterations, parallelism, Some(32)).map_err(|e| {
                    CoreError::validation(
                        "bitwarden_invalid_kdf",
                        format!("Invalid Argon2id params: {e}"),
                    )
                })?;
            let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
            argon
                .hash_password_into(master_password.as_bytes(), &salt_hash, &mut out)
                .map_err(|e| {
                    CoreError::unavailable(
                        "bitwarden_kdf_failed",
                        format!("Argon2id key derivation failed: {e}"),
                    )
                })?;
            Ok(out)
        }
    }
}

/// Derive the 64-byte stretched master key (`enc_key` + `mac_key`) via RFC 5869 HKDF-Expand.
pub fn stretch_master_key(master_key: &[u8; 32]) -> Result<SymmetricKey, CoreError> {
    let hk = Hkdf::<Sha256>::from_prk(master_key).map_err(|_| {
        CoreError::unavailable("bitwarden_kdf_failed", "Invalid master key length for HKDF")
    })?;
    let mut enc_key = [0u8; 32];
    let mut mac_key = [0u8; 32];
    hk.expand(b"enc", &mut enc_key)
        .map_err(|_| CoreError::unavailable("bitwarden_kdf_failed", "HKDF-Expand(enc) failed"))?;
    hk.expand(b"mac", &mut mac_key)
        .map_err(|_| CoreError::unavailable("bitwarden_kdf_failed", "HKDF-Expand(mac) failed"))?;
    Ok(SymmetricKey {
        enc_key,
        mac_key: Some(mac_key),
    })
}

fn aes256_cbc_decrypt_pkcs7(
    enc_key: &[u8; 32],
    iv: &[u8; 16],
    ciphertext: &[u8],
) -> Result<Vec<u8>, CoreError> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(CoreError::validation(
            "bitwarden_decrypt_failed",
            "Ciphertext length must be a non-zero multiple of 16 bytes",
        ));
    }
    let cipher = Aes256::new(GenericArray::from_slice(enc_key));
    let mut plaintext = Vec::with_capacity(ciphertext.len());
    let mut prev_block = *iv;

    for chunk in ciphertext.chunks_exact(16) {
        let mut block = GenericArray::clone_from_slice(chunk);
        cipher.decrypt_block(&mut block);
        for i in 0..16 {
            plaintext.push(block[i] ^ prev_block[i]);
        }
        prev_block.copy_from_slice(chunk);
    }

    let pad_len = *plaintext.last().unwrap_or(&0) as usize;
    if pad_len == 0 || pad_len > 16 || pad_len > plaintext.len() {
        zeroize_bytes(&mut plaintext);
        return Err(CoreError::validation(
            "bitwarden_decrypt_failed",
            "Invalid PKCS#7 padding during Bitwarden decryption",
        ));
    }
    let pad_start = plaintext.len() - pad_len;
    let mut bad_pad: u8 = 0;
    for &b in &plaintext[pad_start..] {
        bad_pad |= b ^ (pad_len as u8);
    }
    if bad_pad != 0 {
        zeroize_bytes(&mut plaintext);
        return Err(CoreError::validation(
            "bitwarden_decrypt_failed",
            "Corrupted PKCS#7 padding during Bitwarden decryption",
        ));
    }
    plaintext.truncate(pad_start);
    Ok(plaintext)
}

fn aes256_cbc_encrypt_pkcs7(enc_key: &[u8; 32], iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let cipher = Aes256::new(GenericArray::from_slice(enc_key));
    let pad_len = 16 - (plaintext.len() % 16);
    let mut padded = Vec::with_capacity(plaintext.len() + pad_len);
    padded.extend_from_slice(plaintext);
    padded.resize(plaintext.len() + pad_len, pad_len as u8);

    let mut out = Vec::with_capacity(padded.len());
    let mut prev_block = *iv;
    for chunk in padded.chunks_exact(16) {
        let mut xored = [0u8; 16];
        for i in 0..16 {
            xored[i] = chunk[i] ^ prev_block[i];
        }
        let mut block = GenericArray::clone_from_slice(&xored);
        cipher.encrypt_block(&mut block);
        out.extend_from_slice(&block);
        prev_block.copy_from_slice(&block);
    }
    zeroize_bytes(&mut padded);
    out
}

/// Encrypt raw bytes into a Bitwarden Type 2 (`AesCbc256_HmacSha256_B64`) EncString.
pub fn encrypt_enc_string_type2(key: &SymmetricKey, plaintext: &[u8]) -> Result<String, CoreError> {
    let mac_key = key.mac_key.as_ref().ok_or_else(|| {
        CoreError::validation(
            "bitwarden_encrypt_failed",
            "Type 2 EncString encryption requires a 64-byte symmetric key with MAC key",
        )
    })?;
    let mut iv = [0u8; 16];
    rand::rng().fill_bytes(&mut iv);
    let ct = aes256_cbc_encrypt_pkcs7(&key.enc_key, &iv, plaintext);
    let hmac_key = hmac::Key::new(hmac::HMAC_SHA256, mac_key);
    let mut mac_ctx = hmac::Context::with_key(&hmac_key);
    mac_ctx.update(&iv);
    mac_ctx.update(&ct);
    let tag = mac_ctx.sign();
    Ok(format!(
        "2.{}|{}|{}",
        B64.encode(iv),
        B64.encode(&ct),
        B64.encode(tag.as_ref())
    ))
}

/// Decrypt a Bitwarden EncString (Type 2 `AesCbc256_HmacSha256_B64` or Type 0 `AesCbc256_B64`)
/// into raw plaintext bytes.
pub fn decrypt_enc_string_bytes(enc_str: &str, key: &SymmetricKey) -> Result<Vec<u8>, CoreError> {
    let trimmed = enc_str.trim();
    let (enc_type_str, payload) = trimmed.split_once('.').ok_or_else(|| {
        CoreError::validation(
            "bitwarden_decrypt_failed",
            "Malformed Bitwarden EncString: missing type prefix",
        )
    })?;
    let enc_type: u8 = enc_type_str.parse().map_err(|_| {
        CoreError::validation(
            "bitwarden_decrypt_failed",
            format!("Malformed Bitwarden EncString type '{enc_type_str}'"),
        )
    })?;

    match enc_type {
        2 => {
            let parts: Vec<&str> = payload.split('|').collect();
            if parts.len() != 3 {
                return Err(CoreError::validation(
                    "bitwarden_decrypt_failed",
                    "Type 2 EncString must contain iv|ct|mac segments",
                ));
            }
            let iv_vec = B64.decode(parts[0]).map_err(|_| {
                CoreError::validation("bitwarden_decrypt_failed", "Invalid base64 IV in EncString")
            })?;
            let ct = B64.decode(parts[1]).map_err(|_| {
                CoreError::validation(
                    "bitwarden_decrypt_failed",
                    "Invalid base64 ciphertext in EncString",
                )
            })?;
            let mac = B64.decode(parts[2]).map_err(|_| {
                CoreError::validation(
                    "bitwarden_decrypt_failed",
                    "Invalid base64 MAC in EncString",
                )
            })?;
            if iv_vec.len() != 16 || mac.len() != 32 {
                return Err(CoreError::validation(
                    "bitwarden_decrypt_failed",
                    "Invalid IV or MAC length in Type 2 EncString",
                ));
            }
            let mac_key = key.mac_key.as_ref().ok_or_else(|| {
                CoreError::validation(
                    "bitwarden_decrypt_failed",
                    "Symmetric key lacks MAC key required for Type 2 EncString",
                )
            })?;
            let hmac_key = hmac::Key::new(hmac::HMAC_SHA256, mac_key);
            let mut msg = Vec::with_capacity(iv_vec.len() + ct.len());
            msg.extend_from_slice(&iv_vec);
            msg.extend_from_slice(&ct);
            hmac::verify(&hmac_key, &msg, &mac).map_err(|_| {
                CoreError::validation(
                    "bitwarden_decrypt_failed",
                    "HMAC-SHA256 verification failed (wrong master password or tampered ciphertext)",
                )
            })?;
            let mut iv = [0u8; 16];
            iv.copy_from_slice(&iv_vec);
            aes256_cbc_decrypt_pkcs7(&key.enc_key, &iv, &ct)
        }
        0 => {
            let parts: Vec<&str> = payload.split('|').collect();
            if parts.len() != 2 {
                return Err(CoreError::validation(
                    "bitwarden_decrypt_failed",
                    "Type 0 EncString must contain iv|ct segments",
                ));
            }
            let iv_vec = B64.decode(parts[0]).map_err(|_| {
                CoreError::validation("bitwarden_decrypt_failed", "Invalid base64 IV in EncString")
            })?;
            let ct = B64.decode(parts[1]).map_err(|_| {
                CoreError::validation(
                    "bitwarden_decrypt_failed",
                    "Invalid base64 ciphertext in EncString",
                )
            })?;
            if iv_vec.len() != 16 {
                return Err(CoreError::validation(
                    "bitwarden_decrypt_failed",
                    "Invalid IV length in Type 0 EncString",
                ));
            }
            let mut iv = [0u8; 16];
            iv.copy_from_slice(&iv_vec);
            aes256_cbc_decrypt_pkcs7(&key.enc_key, &iv, &ct)
        }
        3 | 4 => Err(CoreError::unavailable(
            "bitwarden_org_rsa_unsupported",
            "RSA-OAEP organization cipher keys (EncString type 3/4) are not yet supported; use a personal vault or symmetric collection",
        )),
        other => Err(CoreError::validation(
            "bitwarden_unsupported_enc_type",
            format!("Unsupported Bitwarden EncString type {other}"),
        )),
    }
}

/// Decrypt a Bitwarden EncString into a UTF-8 string.
pub fn decrypt_enc_string_utf8(enc_str: &str, key: &SymmetricKey) -> Result<String, CoreError> {
    let mut bytes = decrypt_enc_string_bytes(enc_str, key)?;
    match String::from_utf8(bytes.clone()) {
        Ok(s) => {
            zeroize_bytes(&mut bytes);
            Ok(s)
        }
        Err(_) => {
            zeroize_bytes(&mut bytes);
            Err(CoreError::validation(
                "bitwarden_decrypt_failed",
                "Decrypted Bitwarden field is not valid UTF-8",
            ))
        }
    }
}

/// Decrypt a protected symmetric key EncString (user key or per-cipher key) into a `SymmetricKey`.
pub fn decrypt_symmetric_key(
    protected_key: &str,
    wrapping_key: &SymmetricKey,
) -> Result<SymmetricKey, CoreError> {
    let mut raw = decrypt_enc_string_bytes(protected_key, wrapping_key)?;
    let res = match raw.len() {
        64 => {
            let mut enc_key = [0u8; 32];
            let mut mac_key = [0u8; 32];
            enc_key.copy_from_slice(&raw[..32]);
            mac_key.copy_from_slice(&raw[32..64]);
            Ok(SymmetricKey {
                enc_key,
                mac_key: Some(mac_key),
            })
        }
        32 => {
            let mut enc_key = [0u8; 32];
            enc_key.copy_from_slice(&raw[..32]);
            Ok(SymmetricKey {
                enc_key,
                mac_key: None,
            })
        }
        other => Err(CoreError::validation(
            "bitwarden_decrypt_failed",
            format!("Unexpected decrypted symmetric key length: {other} bytes"),
        )),
    };
    zeroize_bytes(&mut raw);
    res
}

/// Decode an RFC 4648 Base32 secret (case-insensitive, ignoring spaces, hyphens, and `=` padding).
fn decode_base32_secret(input: &str) -> Result<Vec<u8>, CoreError> {
    let mut bits: u32 = 0;
    let mut bit_count: u8 = 0;
    let mut out = Vec::new();
    for ch in input.chars() {
        if ch.is_ascii_whitespace() || ch == '-' || ch == '=' {
            continue;
        }
        let val: u32 = match ch.to_ascii_uppercase() {
            'A'..='Z' => (ch.to_ascii_uppercase() as u8 - b'A') as u32,
            '2'..='7' => (ch as u8 - b'2' + 26) as u32,
            _ => {
                return Err(CoreError::validation(
                    "totp_invalid_secret",
                    "TOTP secret contains invalid Base32 characters",
                ));
            }
        };
        bits = (bits << 5) | val;
        bit_count += 5;
        if bit_count >= 8 {
            bit_count -= 8;
            out.push(((bits >> bit_count) & 0xff) as u8);
        }
    }
    if out.is_empty() {
        return Err(CoreError::validation(
            "totp_invalid_secret",
            "TOTP secret is empty",
        ));
    }
    Ok(out)
}

/// Generate a current RFC 6238 TOTP code (or Steam Guard code) from a raw Base32 secret,
/// `otpauth://totp/...` URI, or `steam://...` URI at a given UNIX timestamp.
pub fn generate_totp_code_at(raw_seed: &str, unix_secs: u64) -> Result<String, CoreError> {
    let trimmed = raw_seed.trim();
    if trimmed.is_empty() {
        return Err(CoreError::validation(
            "totp_invalid_secret",
            "TOTP seed is empty",
        ));
    }

    let mut is_steam = false;
    let mut secret_str = trimmed.to_owned();
    let mut digits: u32 = 6;
    let mut period: u64 = 30;
    let mut algorithm = "SHA1".to_owned();

    if let Some(rest) = trimmed.strip_prefix("steam://") {
        is_steam = true;
        secret_str = rest.trim().to_owned();
        digits = 5;
    } else if trimmed.to_ascii_lowercase().starts_with("otpauth://") {
        let parsed = Url::parse(trimmed).map_err(|_| {
            CoreError::validation("totp_invalid_uri", "Malformed otpauth:// TOTP URI")
        })?;
        let mut found_secret = None;
        for (k, v) in parsed.query_pairs() {
            match k.to_ascii_lowercase().as_str() {
                "secret" => found_secret = Some(v.into_owned()),
                "digits" => {
                    if let Ok(d) = v.parse::<u32>()
                        && (5..=8).contains(&d)
                    {
                        digits = d;
                    }
                }
                "period" => {
                    if let Ok(p) = v.parse::<u64>()
                        && p > 0
                        && p <= 3600
                    {
                        period = p;
                    }
                }
                "algorithm" => {
                    algorithm = v.to_ascii_uppercase();
                }
                _ => {}
            }
        }
        secret_str = found_secret.ok_or_else(|| {
            CoreError::validation(
                "totp_invalid_uri",
                "otpauth:// URI is missing secret parameter",
            )
        })?;
    }

    let mut key_bytes = decode_base32_secret(&secret_str)?;
    let counter = (unix_secs / period).to_be_bytes();
    let hmac_alg = match algorithm.as_str() {
        "SHA1" | "SHA-1" => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
        "SHA256" | "SHA-256" => hmac::HMAC_SHA256,
        "SHA512" | "SHA-512" => hmac::HMAC_SHA512,
        other => {
            zeroize_bytes(&mut key_bytes);
            return Err(CoreError::validation(
                "totp_unsupported_algorithm",
                format!("Unsupported TOTP algorithm '{other}'"),
            ));
        }
    };
    let hmac_key = hmac::Key::new(hmac_alg, &key_bytes);
    let tag = hmac::sign(&hmac_key, &counter);
    zeroize_bytes(&mut key_bytes);

    let digest = tag.as_ref();
    let offset = (digest[digest.len() - 1] & 0x0f) as usize;
    let binary = (((digest[offset] & 0x7f) as u32) << 24)
        | ((digest[offset + 1] as u32) << 16)
        | ((digest[offset + 2] as u32) << 8)
        | (digest[offset + 3] as u32);

    if is_steam {
        const STEAM_ALPHABET: &[u8] = b"23456789BCDFGHJKMNPQRTVWXY";
        let mut code_num = binary;
        let mut out = String::with_capacity(5);
        for _ in 0..5 {
            let idx = (code_num as usize) % STEAM_ALPHABET.len();
            out.push(STEAM_ALPHABET[idx] as char);
            code_num /= STEAM_ALPHABET.len() as u32;
        }
        return Ok(out);
    }

    let modulus = 10u32.pow(digits);
    let code = binary % modulus;
    Ok(format!("{code:0width$}", width = digits as usize))
}

/// Generate a current RFC 6238 TOTP code using the system wall clock.
pub fn generate_totp_code(raw_seed: &str) -> Result<String, CoreError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    generate_totp_code_at(raw_seed, now)
}

/// Extract normalized lowercase hostname from a URI or bare host string.
pub fn extract_normalized_hostname(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = Url::parse(trimmed)
        && let Some(host) = parsed.host_str()
    {
        return Some(host.trim_end_matches('.').to_ascii_lowercase());
    }
    let with_scheme = format!("https://{trimmed}");
    if let Ok(parsed) = Url::parse(&with_scheme)
        && let Some(host) = parsed.host_str()
    {
        return Some(host.trim_end_matches('.').to_ascii_lowercase());
    }
    None
}

fn json_get_ci<'a>(obj: &'a Value, camel: &str, pascal: &str) -> Option<&'a Value> {
    obj.get(camel).or_else(|| obj.get(pascal))
}

fn parse_kdf_from_json(body: &Value) -> Option<BitwardenKdfParams> {
    let kdf_type = json_get_ci(body, "kdf", "Kdf").and_then(Value::as_u64)?;
    let iterations = json_get_ci(body, "kdfIterations", "KdfIterations")
        .and_then(Value::as_u64)
        .unwrap_or(600_000) as u32;
    match kdf_type {
        0 => Some(BitwardenKdfParams::Pbkdf2Sha256 { iterations }),
        1 => {
            let memory_mb = json_get_ci(body, "kdfMemory", "KdfMemory")
                .and_then(Value::as_u64)
                .unwrap_or(64) as u32;
            let parallelism = json_get_ci(body, "kdfParallelism", "KdfParallelism")
                .and_then(Value::as_u64)
                .unwrap_or(4) as u32;
            Some(BitwardenKdfParams::Argon2id {
                iterations,
                memory_mb,
                parallelism,
            })
        }
        _ => None,
    }
}

struct AuthenticatedVaultSession {
    access_token: String,
    user_key: SymmetricKey,
    org_keys: std::collections::HashMap<String, SymmetricKey>,
    profile_email: Option<String>,
    sync_body: Option<Value>,
}

impl Drop for AuthenticatedVaultSession {
    fn drop(&mut self) {
        zeroize_string(&mut self.access_token);
    }
}

impl std::fmt::Debug for AuthenticatedVaultSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthenticatedVaultSession")
            .field("access_token", &"[REDACTED]")
            .field("user_key", &self.user_key)
            .field("org_key_count", &self.org_keys.len())
            .field("profile_email", &self.profile_email)
            .finish()
    }
}

// =============================================================================
// BitwardenVaultClient
// =============================================================================

#[derive(Clone)]
pub struct BitwardenVaultClient {
    config: BitwardenVaultConfig,
    client: reqwest::Client,
}

impl std::fmt::Debug for BitwardenVaultClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BitwardenVaultClient")
            .field("config", &self.config)
            .finish()
    }
}

impl BitwardenVaultClient {
    pub fn new(config: BitwardenVaultConfig) -> Result<Self, CoreError> {
        if config.allow_local_test_http {
            validate_self_hosted_endpoint(&config.server_url, true)?;
        } else {
            validate_bitwarden_server_origin(&config.server_url)?;
        }
        if config.email.trim().is_empty()
            || config.client_id.trim().is_empty()
            || config.client_secret.trim().is_empty()
            || config.master_password.is_empty()
        {
            return Err(CoreError::validation(
                "bitwarden_vault_unconfigured",
                "Bitwarden instance is missing required credentials (email, clientId, clientSecret, masterPassword)",
            ));
        }

        let mut default_headers = reqwest::header::HeaderMap::new();
        default_headers.insert(
            reqwest::header::HeaderName::from_static("bitwarden-client-name"),
            reqwest::header::HeaderValue::from_static("cli"),
        );
        default_headers.insert(
            reqwest::header::HeaderName::from_static("bitwarden-client-version"),
            reqwest::header::HeaderValue::from_static("2026.10.1"),
        );
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(default_headers)
            .build()
            .map_err(|e| CoreError::unavailable("bitwarden_client_init", e.to_string()))?;
        Ok(Self { config, client })
    }

    fn secrets(&self) -> Vec<&str> {
        vec![
            self.config.client_secret.as_str(),
            self.config.master_password.as_str(),
        ]
    }

    /// Authenticate with API key, derive master key on blocking pool, decrypt user symmetric key,
    /// and optionally fetch `/api/sync`.
    async fn authenticate_and_unlock(
        &self,
        fetch_sync: bool,
    ) -> Result<AuthenticatedVaultSession, CoreError> {
        let secrets = self.secrets();
        let base = self.config.server_url.trim_end_matches('/');

        // Step 1: API key OAuth token exchange (`/identity/connect/token`)
        let token_url = format!("{base}/identity/connect/token");
        let device_id = Uuid::new_v4().to_string();
        let token_resp = self
            .client
            .post(&token_url)
            .form(&[
                ("grant_type", "client_credentials"),
                ("scope", "api"),
                ("client_id", self.config.client_id.as_str()),
                ("client_secret", self.config.client_secret.as_str()),
                ("deviceType", "21"),
                ("deviceIdentifier", device_id.as_str()),
                ("deviceName", "botseat"),
            ])
            .send()
            .await
            .map_err(|e| {
                CoreError::unavailable(
                    "bitwarden_upstream_error",
                    redact_text(&e.to_string(), &secrets),
                )
            })?;
        if !token_resp.status().is_success() {
            return Err(CoreError::unavailable(
                "bitwarden_auth_failed",
                format!(
                    "Bitwarden identity endpoint returned {}",
                    token_resp.status()
                ),
            ));
        }
        let token_body = read_bounded_json(token_resp, "bitwarden_auth_failed", "token").await?;
        let access_token = token_body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::unavailable("bitwarden_auth_failed", "Missing access_token from vault")
            })?
            .to_owned();

        // Step 2: Determine KDF parameters (token response -> fallback `/identity/accounts/prelogin`)
        let mut kdf_params = parse_kdf_from_json(&token_body);
        if kdf_params.is_none() {
            let prelogin_url = format!("{base}/identity/accounts/prelogin");
            if let Ok(resp) = self
                .client
                .post(&prelogin_url)
                .json(&serde_json::json!({ "email": self.config.email.trim() }))
                .send()
                .await
                && resp.status().is_success()
                && let Ok(pre_body) =
                    read_bounded_json(resp, "bitwarden_upstream_error", "prelogin").await
            {
                kdf_params = parse_kdf_from_json(&pre_body);
            }
        }
        let kdf_params = kdf_params.unwrap_or(BitwardenKdfParams::Pbkdf2Sha256 {
            iterations: 600_000,
        });

        let mut protected_key = json_get_ci(&token_body, "key", "Key")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned);

        let mut sync_body: Option<Value> = None;
        let mut profile_email: Option<String> = None;

        // Fetch `/api/sync` if requested OR if protected key was not present in token response
        if fetch_sync || protected_key.is_none() {
            let sync_url = format!("{base}/api/sync");
            let sync_resp = self
                .client
                .get(&sync_url)
                .bearer_auth(&access_token)
                .send()
                .await
                .map_err(|e| {
                    let mut all_sec = secrets.clone();
                    all_sec.push(access_token.as_str());
                    CoreError::unavailable(
                        "bitwarden_upstream_error",
                        redact_text(&e.to_string(), &all_sec),
                    )
                })?;
            if !sync_resp.status().is_success() {
                return Err(CoreError::unavailable(
                    "bitwarden_sync_failed",
                    format!("Bitwarden sync endpoint returned {}", sync_resp.status()),
                ));
            }
            let body = read_bounded_json(sync_resp, "bitwarden_sync_failed", "sync").await?;
            if let Some(profile) = json_get_ci(&body, "profile", "Profile") {
                if let Some(em) = json_get_ci(profile, "email", "Email").and_then(Value::as_str) {
                    profile_email = Some(em.trim().to_owned());
                }
                if protected_key.is_none() {
                    protected_key = json_get_ci(profile, "key", "Key")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned);
                }
            }
            sync_body = Some(body);
        }

        // Verify configured email matches synced profile email when available
        if let Some(ref em) = profile_email
            && !em.eq_ignore_ascii_case(self.config.email.trim())
        {
            return Err(CoreError::forbidden(
                "bitwarden_email_mismatch",
                "Configured BW_EMAIL does not match the Bitwarden account email for this API key",
            ));
        }

        let protected_key = protected_key.ok_or_else(|| {
            CoreError::unavailable(
                "bitwarden_missing_vault_key",
                "Bitwarden vault did not return a protected symmetric key for decryption",
            )
        })?;

        // Step 3: Derive master key & stretched key off the async runtime
        let mut pw_owned = self.config.master_password.clone();
        let email_owned = self.config.email.clone();
        let stretched_key =
            tokio::task::spawn_blocking(move || -> Result<SymmetricKey, CoreError> {
                let master_res = derive_master_key(&pw_owned, &email_owned, kdf_params);
                zeroize_string(&mut pw_owned);
                let mut master_key = master_res?;
                let stretched = stretch_master_key(&master_key);
                zeroize_bytes(&mut master_key);
                stretched
            })
            .await
            .map_err(|e| {
                CoreError::unavailable("bitwarden_kdf_failed", format!("KDF task panicked: {e}"))
            })??;

        let user_key = decrypt_symmetric_key(&protected_key, &stretched_key)?;

        // Decrypt any symmetric organization keys if present in sync profile
        let mut org_keys = std::collections::HashMap::new();
        if let Some(ref body) = sync_body
            && let Some(orgs) = json_get_ci(body, "profile", "Profile")
                .and_then(|p| json_get_ci(p, "organizations", "Organizations"))
                .and_then(Value::as_array)
        {
            for org in orgs {
                if let (Some(id), Some(key_str)) = (
                    json_get_ci(org, "id", "Id").and_then(Value::as_str),
                    json_get_ci(org, "key", "Key").and_then(Value::as_str),
                ) && (key_str.starts_with("2.") || key_str.starts_with("0."))
                    && let Ok(sym) = decrypt_symmetric_key(key_str, &user_key)
                {
                    org_keys.insert(id.to_owned(), sym);
                }
            }
        }

        Ok(AuthenticatedVaultSession {
            access_token,
            user_key,
            org_keys,
            profile_email,
            sync_body,
        })
    }

    fn resolve_cipher_key<'a>(
        &self,
        cipher: &Value,
        session: &'a AuthenticatedVaultSession,
    ) -> Result<std::borrow::Cow<'a, SymmetricKey>, CoreError> {
        let base_key: &SymmetricKey = if let Some(org_id) =
            json_get_ci(cipher, "organizationId", "OrganizationId")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        {
            session.org_keys.get(org_id).ok_or_else(|| {
                CoreError::unavailable(
                    "bitwarden_org_rsa_unsupported",
                    "Organization cipher key requires RSA-OAEP decryption or was unavailable in sync profile",
                )
            })?
        } else {
            &session.user_key
        };

        if let Some(cipher_key_enc) = json_get_ci(cipher, "key", "Key")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            let cipher_key = decrypt_symmetric_key(cipher_key_enc, base_key)?;
            Ok(std::borrow::Cow::Owned(cipher_key))
        } else {
            Ok(std::borrow::Cow::Borrowed(base_key))
        }
    }

    /// Real end-to-end connectivity, email, master-password unlock, and vault sync verification.
    pub async fn verify_connection(&self) -> Result<BitwardenVerifyResult, CoreError> {
        let session = self.authenticate_and_unlock(true).await?;
        let ciphers = session
            .sync_body
            .as_ref()
            .and_then(|b| json_get_ci(b, "ciphers", "Ciphers"))
            .and_then(Value::as_array);
        let mut login_count = 0usize;
        if let Some(items) = ciphers {
            for item in items {
                let is_login = json_get_ci(item, "type", "Type").and_then(Value::as_u64) == Some(1);
                let is_deleted =
                    json_get_ci(item, "deletedDate", "DeletedDate").is_some_and(|v| !v.is_null());
                if is_login && !is_deleted {
                    login_count += 1;
                }
            }
        }
        Ok(BitwardenVerifyResult {
            email: session
                .profile_email
                .clone()
                .unwrap_or_else(|| self.config.email.trim().to_owned()),
            login_count,
        })
    }

    /// Search Login items in the real Bitwarden / Vaultwarden vault, decrypting ONLY non-secret
    /// metadata (`title`, `uris`, `hostnames`) and NEVER returning `username`, `password`, or `totp`.
    pub async fn search_login_items(
        &self,
        hostname_filter: Option<&str>,
        title_or_query: Option<&str>,
    ) -> Result<Vec<BitwardenLoginItemMeta>, CoreError> {
        let session = self.authenticate_and_unlock(true).await?;
        let ciphers = session
            .sync_body
            .as_ref()
            .and_then(|b| json_get_ci(b, "ciphers", "Ciphers"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let target_host = hostname_filter.and_then(extract_normalized_hostname);
        let query_lower = title_or_query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        let mut results = Vec::new();
        for cipher in ciphers {
            let is_login = json_get_ci(&cipher, "type", "Type").and_then(Value::as_u64) == Some(1);
            let is_deleted =
                json_get_ci(&cipher, "deletedDate", "DeletedDate").is_some_and(|v| !v.is_null());
            if !is_login || is_deleted {
                continue;
            }
            let Some(item_id) = json_get_ci(&cipher, "id", "Id")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            let Ok(cipher_key) = self.resolve_cipher_key(&cipher, &session) else {
                // Skip organization items whose key cannot be unwrapped in personal-vault mode
                continue;
            };

            let title = json_get_ci(&cipher, "name", "Name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .and_then(|enc| decrypt_enc_string_utf8(enc, cipher_key.as_ref()).ok())
                .unwrap_or_default();

            let mut uris = Vec::new();
            let mut hostnames = Vec::new();
            if let Some(raw_uris) = json_get_ci(&cipher, "login", "Login")
                .and_then(|l| json_get_ci(l, "uris", "Uris"))
                .and_then(Value::as_array)
            {
                for u in raw_uris {
                    if let Some(enc_uri) = json_get_ci(u, "uri", "Uri")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        && let Ok(dec_uri) = decrypt_enc_string_utf8(enc_uri, cipher_key.as_ref())
                    {
                        if let Some(h) = extract_normalized_hostname(&dec_uri)
                            && !hostnames.contains(&h)
                        {
                            hostnames.push(h);
                        }
                        uris.push(dec_uri);
                    }
                }
            }

            let matches_host = match target_host.as_deref() {
                Some(th) => hostnames.iter().any(|h| h == th),
                None => true,
            };
            let matches_query = match query_lower.as_deref() {
                Some(q) => {
                    title.to_ascii_lowercase().contains(q)
                        || hostnames.iter().any(|h| h.contains(q))
                        || uris.iter().any(|u| u.to_ascii_lowercase().contains(q))
                }
                None => true,
            };

            if matches_host && matches_query {
                results.push(BitwardenLoginItemMeta {
                    item_id: item_id.to_owned(),
                    title,
                    uris,
                    hostnames,
                });
                if results.len() >= MAX_SEARCH_RESULTS {
                    break;
                }
            }
        }

        Ok(results)
    }

    /// Fetch non-secret metadata (`title`, `uris`, `hostnames`) for a single Login cipher.
    /// NEVER decrypts or reads `username`, `password`, or `totp`.
    pub async fn fetch_login_item_metadata(
        &self,
        item_id: &str,
    ) -> Result<BitwardenLoginItemMeta, CoreError> {
        let secrets = self.secrets();
        let base = self.config.server_url.trim_end_matches('/');
        let session = self.authenticate_and_unlock(false).await?;

        const PATH_SEG_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
            .remove(b'-')
            .remove(b'_')
            .remove(b'.')
            .remove(b'~');
        let cipher_url = format!(
            "{base}/api/ciphers/{}",
            percent_encoding::utf8_percent_encode(item_id, PATH_SEG_SET)
        );
        let cipher_resp = self
            .client
            .get(&cipher_url)
            .bearer_auth(&session.access_token)
            .send()
            .await
            .map_err(|e| {
                let mut all_sec = secrets.clone();
                all_sec.push(session.access_token.as_str());
                CoreError::unavailable(
                    "bitwarden_upstream_error",
                    redact_text(&e.to_string(), &all_sec),
                )
            })?;
        if !cipher_resp.status().is_success() {
            return Err(CoreError::not_found(
                "bitwarden_item_not_found",
                format!(
                    "Bitwarden item '{item_id}' returned {}",
                    cipher_resp.status()
                ),
            ));
        }
        let cipher = read_bounded_json(cipher_resp, "bitwarden_upstream_error", "cipher").await?;
        let is_login = json_get_ci(&cipher, "type", "Type").and_then(Value::as_u64) == Some(1)
            || cipher.get("itemType").and_then(Value::as_str) == Some("login");
        let is_deleted =
            json_get_ci(&cipher, "deletedDate", "DeletedDate").is_some_and(|v| !v.is_null());
        if !is_login || is_deleted {
            return Err(CoreError::forbidden(
                "bitwarden_not_login_item",
                "Target Bitwarden vault item is not an active Login item",
            ));
        }

        let session = if json_get_ci(&cipher, "organizationId", "OrganizationId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
            && session.sync_body.is_none()
        {
            self.authenticate_and_unlock(true).await?
        } else {
            session
        };
        let cipher_key = self.resolve_cipher_key(&cipher, &session)?;

        let title = json_get_ci(&cipher, "name", "Name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .and_then(|enc| decrypt_enc_string_utf8(enc, cipher_key.as_ref()).ok())
            .unwrap_or_default();

        let mut uris = Vec::new();
        let mut hostnames = Vec::new();
        if let Some(raw_uris) = json_get_ci(&cipher, "login", "Login")
            .and_then(|l| json_get_ci(l, "uris", "Uris"))
            .and_then(Value::as_array)
        {
            for u in raw_uris {
                if let Some(enc_uri) = json_get_ci(u, "uri", "Uri")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    && let Ok(dec_uri) = decrypt_enc_string_utf8(enc_uri, cipher_key.as_ref())
                {
                    if let Some(h) = extract_normalized_hostname(&dec_uri)
                        && !hostnames.contains(&h)
                    {
                        hostnames.push(h);
                    }
                    uris.push(dec_uri);
                }
            }
        }

        Ok(BitwardenLoginItemMeta {
            item_id: item_id.to_owned(),
            title,
            uris,
            hostnames,
        })
    }

    /// Perform real API-key login + vault unlock + cipher fetch + EncString decryption for a
    /// single approved Login item field (`username`, `password`, or `totp`).
    /// For `totp`, computes the real current RFC 6238 code rather than returning the raw seed.
    pub async fn fetch_approved_login_field(
        &self,
        item_id: &str,
        field: &str,
    ) -> Result<BitwardenFetchedCredential, CoreError> {
        if !matches!(field, "username" | "password" | "totp") {
            return Err(CoreError::forbidden(
                "bitwarden_action_forbidden",
                "Only read-only Login fields (username, password, totp) are permitted",
            ));
        }

        let secrets = self.secrets();
        let base = self.config.server_url.trim_end_matches('/');
        let session = self.authenticate_and_unlock(false).await?;

        // Fetch the exact Login cipher (`/api/ciphers/{item_id}`)
        const PATH_SEG_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
            .remove(b'-')
            .remove(b'_')
            .remove(b'.')
            .remove(b'~');
        let cipher_url = format!(
            "{base}/api/ciphers/{}",
            percent_encoding::utf8_percent_encode(item_id, PATH_SEG_SET)
        );
        let cipher_resp = self
            .client
            .get(&cipher_url)
            .bearer_auth(&session.access_token)
            .send()
            .await
            .map_err(|e| {
                let mut all_sec = secrets.clone();
                all_sec.push(session.access_token.as_str());
                CoreError::unavailable(
                    "bitwarden_upstream_error",
                    redact_text(&e.to_string(), &all_sec),
                )
            })?;
        if !cipher_resp.status().is_success() {
            return Err(CoreError::not_found(
                "bitwarden_item_not_found",
                format!(
                    "Bitwarden item '{item_id}' returned {}",
                    cipher_resp.status()
                ),
            ));
        }
        let cipher = read_bounded_json(cipher_resp, "bitwarden_upstream_error", "cipher").await?;

        // Verify item type is strictly Login (Bitwarden type == 1) and not deleted
        let is_login = json_get_ci(&cipher, "type", "Type").and_then(Value::as_u64) == Some(1)
            || cipher.get("itemType").and_then(Value::as_str) == Some("login");
        let is_deleted =
            json_get_ci(&cipher, "deletedDate", "DeletedDate").is_some_and(|v| !v.is_null());
        if !is_login || is_deleted {
            return Err(CoreError::forbidden(
                "bitwarden_not_login_item",
                "Target Bitwarden vault item is not an active Login item",
            ));
        }

        // If the cipher belongs to an org and we haven't fetched sync yet, fetch sync to unwrap org key
        let session = if json_get_ci(&cipher, "organizationId", "OrganizationId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
            && session.sync_body.is_none()
        {
            self.authenticate_and_unlock(true).await?
        } else {
            session
        };

        let cipher_key = self.resolve_cipher_key(&cipher, &session)?;
        let login = json_get_ci(&cipher, "login", "Login").unwrap_or(&cipher);
        let pascal_field = match field {
            "username" => "Username",
            "password" => "Password",
            "totp" => "Totp",
            _ => field,
        };
        let enc_value = json_get_ci(login, field, pascal_field)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                CoreError::not_found(
                    "bitwarden_field_missing",
                    format!("Approved field '{field}' is not present on vault item '{item_id}'"),
                )
            })?;

        let mut decrypted = decrypt_enc_string_utf8(enc_value, cipher_key.as_ref())?;
        let final_value = if field == "totp" {
            let code_res = generate_totp_code(&decrypted);
            zeroize_string(&mut decrypted);
            code_res?
        } else {
            decrypted
        };

        Ok(BitwardenFetchedCredential {
            item_id: item_id.to_owned(),
            field: field.to_owned(),
            value: final_value,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pbkdf2_hkdf_encstring_type2_and_per_cipher_key_roundtrip() {
        let master_key = derive_master_key(
            "correct-horse-battery-staple",
            "Alice@Example.COM",
            BitwardenKdfParams::Pbkdf2Sha256 { iterations: 1000 },
        )
        .expect("derive pbkdf2");
        let stretched = stretch_master_key(&master_key).expect("stretch");

        // Create random 64-byte user symmetric key and wrap it as Bitwarden protected Key
        let user_key = SymmetricKey {
            enc_key: [0x11u8; 32],
            mac_key: Some([0x22u8; 32]),
        };
        let mut raw_user_key = [0u8; 64];
        raw_user_key[..32].copy_from_slice(&user_key.enc_key);
        raw_user_key[32..].copy_from_slice(user_key.mac_key.as_ref().unwrap());
        let protected_user_key =
            encrypt_enc_string_type2(&stretched, &raw_user_key).expect("encrypt user key");

        let unwrapped = decrypt_symmetric_key(&protected_user_key, &stretched).expect("unwrap");
        assert_eq!(unwrapped.enc_key, user_key.enc_key);
        assert_eq!(unwrapped.mac_key, user_key.mac_key);

        // Encrypt & decrypt a Login password directly with user key
        let enc_pw = encrypt_enc_string_type2(&unwrapped, b"S3cr3t!Pass#2026").expect("encrypt pw");
        assert!(enc_pw.starts_with("2."));
        assert!(!enc_pw.contains("S3cr3t"));
        assert_eq!(
            decrypt_enc_string_utf8(&enc_pw, &unwrapped).expect("decrypt pw"),
            "S3cr3t!Pass#2026"
        );

        // Tampering with ciphertext MUST fail HMAC verification
        let mut tampered = enc_pw.clone();
        let last = tampered.pop().unwrap();
        tampered.push(if last == 'A' { 'B' } else { 'A' });
        assert!(decrypt_enc_string_utf8(&tampered, &unwrapped).is_err());

        // Wrong master password MUST fail decryption
        let wrong_mk = derive_master_key(
            "wrong-password",
            "alice@example.com",
            BitwardenKdfParams::Pbkdf2Sha256 { iterations: 1000 },
        )
        .unwrap();
        let wrong_stretched = stretch_master_key(&wrong_mk).unwrap();
        assert!(decrypt_symmetric_key(&protected_user_key, &wrong_stretched).is_err());
    }

    #[test]
    fn argon2id_kdf_and_type0_legacy_encstring_work() {
        let mk = derive_master_key(
            "argon-pass",
            "user@vault.local",
            BitwardenKdfParams::Argon2id {
                iterations: 2,
                memory_mb: 16,
                parallelism: 1,
            },
        )
        .expect("derive argon2id");
        let stretched = stretch_master_key(&mk).expect("stretch");
        assert_ne!(stretched.enc_key, [0u8; 32]);

        // Type 0 EncString (AES-256-CBC without MAC)
        let iv = [0x42u8; 16];
        let ct = aes256_cbc_encrypt_pkcs7(&stretched.enc_key, &iv, b"legacy-secret");
        let type0 = format!("0.{}|{}", B64.encode(iv), B64.encode(&ct));
        assert_eq!(
            decrypt_enc_string_utf8(&type0, &stretched).expect("decrypt type 0"),
            "legacy-secret"
        );
    }

    #[test]
    fn rfc6238_totp_test_vectors_and_otpauth_uri() {
        // RFC 6238 test vector for SHA1 secret "12345678901234567890" (Base32: GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ)
        // At t = 59 (counter = 1), 8-digit TOTP = "94287082", 6-digit = "287082"
        let seed_b32 = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
        assert_eq!(generate_totp_code_at(seed_b32, 59).unwrap(), "287082");

        let uri = format!(
            "otpauth://totp/Example:alice@example.com?secret={seed_b32}&issuer=Example&digits=8&period=30&algorithm=SHA1"
        );
        assert_eq!(generate_totp_code_at(&uri, 59).unwrap(), "94287082");

        // Steam Guard 5-char output
        let steam = generate_totp_code_at(&format!("steam://{seed_b32}"), 59).unwrap();
        assert_eq!(steam.len(), 5);
    }

    #[test]
    fn independent_golden_vectors_pbkdf2_argon2id_hkdf_and_encstring_type0_type2() {
        // 1. PBKDF2-HMAC-SHA256 (verified independently with Python hashlib.pbkdf2_hmac)
        let pbkdf2_mk = derive_master_key(
            "correct-horse-battery-staple",
            "Alice@Example.COM",
            BitwardenKdfParams::Pbkdf2Sha256 { iterations: 1000 },
        )
        .expect("pbkdf2 golden");
        assert_eq!(
            hex::encode(pbkdf2_mk),
            "99039e13d5e294e477dfca8432654d8f5aa62497ac9664b25efbce0be8c05489"
        );

        // 2. HKDF-Expand (verified independently with RFC 5869 HMAC-SHA256(mk, info||0x01))
        let stretched = stretch_master_key(&pbkdf2_mk).expect("hkdf golden");
        assert_eq!(
            hex::encode(stretched.enc_key),
            "454c4c1170f0a25f189d5eccda508682a22325f9d5a9a2a205b24c5beac172ed"
        );
        assert_eq!(
            hex::encode(stretched.mac_key.unwrap()),
            "50ba5c65b33d6efd22d35b1b8329817bfc6e2a174ffbbd88ad23f16c251f66ab"
        );

        // 3. EncString Type 0 & Type 2 (verified independently with OpenSSL AES-256-CBC + HMAC-SHA256)
        let type0_golden =
            "0.AAECAwQFBgcICQoLDA0ODw==|poBIsXN35oxcT2Uqrx6gCiJRoKP91r6KiQrZHjyxBpc=";
        let type2_golden = "2.AAECAwQFBgcICQoLDA0ODw==|poBIsXN35oxcT2Uqrx6gCiJRoKP91r6KiQrZHjyxBpc=|M5TEsdRwiHJy/D6KOzsNTe9JxFBei0xnchV+wJNzvMM=";
        assert_eq!(
            decrypt_enc_string_utf8(type0_golden, &stretched).expect("type 0 golden"),
            "golden-bitwarden-secret-2026"
        );
        assert_eq!(
            decrypt_enc_string_utf8(type2_golden, &stretched).expect("type 2 golden"),
            "golden-bitwarden-secret-2026"
        );

        // 4. Argon2id (verified independently with Node crypto.argon2Sync, salt=SHA-256("user@vault.local"))
        let argon_mk = derive_master_key(
            "argon-pass",
            "User@Vault.Local",
            BitwardenKdfParams::Argon2id {
                iterations: 2,
                memory_mb: 16,
                parallelism: 1,
            },
        )
        .expect("argon2id golden");
        assert_eq!(
            hex::encode(argon_mk),
            "fd4b539528e9b163ae22b31e848fd5612f72bc8e1de5da4bae3ba1ae48de2597"
        );

        // 5. Secret-bearing structs redact Debug output
        let cfg = BitwardenVaultConfig {
            server_url: "https://vault.example.com".to_owned(),
            email: "alice@example.com".to_owned(),
            client_id: "user.cid".to_owned(),
            client_secret: "TOP_SECRET_CLIENT".to_owned(),
            master_password: "  leading-space-pw  ".to_owned(),
            allow_local_test_http: false,
        };
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("TOP_SECRET_CLIENT"));
        assert!(!dbg.contains("leading-space-pw"));
        assert!(dbg.contains("[REDACTED]"));

        let cred = BitwardenFetchedCredential {
            item_id: "item-1".to_owned(),
            field: "password".to_owned(),
            value: "PLAIN_PW_VALUE".to_owned(),
        };
        let cred_dbg = format!("{cred:?}");
        assert!(!cred_dbg.contains("PLAIN_PW_VALUE"));
        assert!(cred_dbg.contains("[REDACTED]"));
    }
}
