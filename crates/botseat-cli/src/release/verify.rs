//! Strict Sigstore bundle (`.sigstore.json`) and `SHA256SUMS` verification.
//!
//! Security invariants (P0-1):
//! 1. Production verification NEVER accepts an untrusted bundle-supplied `publicKey.rawBytes`.
//! 2. Embeds the official Sigstore Public Good Instance `trusted_root.json` (Fulcio CA chains + Rekor public keys).
//! 3. Strictly parses X.509 DER certificates (RFC 5280):
//!    - Verifies full cryptographic signature chain from leaf -> intermediates -> embedded Fulcio Root CA via `ring`
//!    - Verifies BasicConstraints `cA = true` on issuer certificates
//!    - Parses X.509 SubjectAltName extension (OID `2.5.29.17`) URI entry: must match `https://github.com/{repo}/.github/workflows/...`
//!    - Parses Fulcio OIDC Issuer extension (OID `1.3.6.1.4.1.57264.1.1` or `.1.8`): must equal `https://token.actions.githubusercontent.com`
//! 4. Verifies Rekor `tlogEntries`:
//!    - Canonicalizes `{body, integratedTime, logID, logIndex}` per RFC 8785 (JCS)
//!    - Cryptographically verifies `inclusionPromise.signedEntryTimestamp` (SET) against embedded Rekor public key
//!    - Decodes `body` (`hashedrekord`) and checks payload SHA-256 digest & certificate binding match.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ECDSA_P256_SHA256_ASN1, ECDSA_P384_SHA384_ASN1, ED25519, UnparsedPublicKey};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::compose::validate_compose_yaml;
use crate::errors::{CliError, CliResult, DeployErrorCode};

/// Official Sigstore Public Good Instance trust root embedded at compile time.
const EMBEDDED_SIGSTORE_TRUSTED_ROOT_JSON: &str =
    include_str!("../../assets/sigstore_trusted_root.json");

/// GitHub Actions OIDC issuer expected in Fulcio certificates.
pub const GITHUB_ACTIONS_OIDC_ISSUER: &str = "https://token.actions.githubusercontent.com";

// DER-encoded OID value bytes (without tag 0x06 and length).
const OID_ECDSA_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02]; // 1.2.840.10045.4.3.2
const OID_ECDSA_SHA384: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x03]; // 1.2.840.10045.4.3.3
const OID_ED25519: &[u8] = &[0x2B, 0x65, 0x70]; // 1.3.101.112
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01]; // 1.2.840.10045.2.1
const OID_SECP256R1: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07]; // 1.2.840.10045.3.1.7
const OID_SECP384R1: &[u8] = &[0x2B, 0x81, 0x04, 0x00, 0x22]; // 1.3.132.0.34
const OID_SAN: &[u8] = &[0x55, 0x1D, 0x11]; // 2.5.29.17
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x13]; // 2.5.29.19
// 1.3.6.1.4.1.57264.1.1 (Fulcio OIDC Issuer v1)
const OID_FULCIO_ISSUER_V1: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x83, 0xBF, 0x30, 0x01, 0x01];
// 1.3.6.1.4.1.57264.1.8 (Fulcio OIDC Issuer v2)
const OID_FULCIO_ISSUER_V2: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x83, 0xBF, 0x30, 0x01, 0x08];

/// Trusted Fulcio CA certificates and Rekor transparency log public keys.
#[derive(Debug, Clone)]
pub struct SigstoreTrustRoot {
    /// Trusted CA certificates (root & known intermediates) in DER form.
    pub fulcio_ca_certs_der: Vec<Vec<u8>>,
    /// Trusted Rekor log public keys: `(log_id_hex, spki_der)`.
    pub rekor_keys: Vec<(String, Vec<u8>)>,
}

impl SigstoreTrustRoot {
    /// Parse the embedded official Sigstore Public Good `trusted_root.json`.
    pub fn embedded_public_good() -> CliResult<Self> {
        Self::from_trusted_root_json(EMBEDDED_SIGSTORE_TRUSTED_ROOT_JSON)
    }

    /// Parse a Sigstore `trusted_root.json` document.
    pub fn from_trusted_root_json(json_str: &str) -> CliResult<Self> {
        let root: Value = serde_json::from_str(json_str).map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!("Failed to parse Sigstore trust root JSON: {e}"),
            )
        })?;

        let mut fulcio_ca_certs_der = Vec::new();
        if let Some(cas) = root.get("certificateAuthorities").and_then(Value::as_array) {
            for ca in cas {
                if let Some(certs) = ca
                    .get("certChain")
                    .and_then(|c| c.get("certificates"))
                    .and_then(Value::as_array)
                {
                    for c in certs {
                        if let Some(b64) = c.get("rawBytes").and_then(Value::as_str)
                            && let Ok(der) = BASE64.decode(b64)
                        {
                            fulcio_ca_certs_der.push(der);
                        }
                    }
                }
            }
        }

        let mut rekor_keys = Vec::new();
        if let Some(tlogs) = root.get("tlogs").and_then(Value::as_array) {
            for tl in tlogs {
                if let Some(pk_b64) = tl
                    .get("publicKey")
                    .and_then(|p| p.get("rawBytes"))
                    .and_then(Value::as_str)
                    && let Ok(spki_der) = BASE64.decode(pk_b64)
                {
                    let log_id_hex = tl
                        .get("logId")
                        .and_then(|l| l.get("keyId"))
                        .and_then(Value::as_str)
                        .and_then(|b64| BASE64.decode(b64).ok())
                        .map(hex::encode)
                        .unwrap_or_else(|| sha256_hex(&spki_der));
                    rekor_keys.push((log_id_hex, spki_der));
                }
            }
        }

        if fulcio_ca_certs_der.is_empty() || rekor_keys.is_empty() {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "Sigstore trust root contains no Fulcio CAs or Rekor keys",
            ));
        }

        Ok(Self {
            fulcio_ca_certs_der,
            rekor_keys,
        })
    }
}

/// Compute lowercase hex SHA-256 of bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

/// Verify `payload` matches the SHA-256 digest listed for `asset_name` inside `SHA256SUMS`.
pub fn verify_sha256_sums(sums_text: &str, asset_name: &str, payload: &[u8]) -> CliResult<String> {
    let actual = sha256_hex(payload);
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(expected_hash) = parts.next() else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        let cleaned_name = raw_name.trim_start_matches('*').trim_start_matches("./");
        if cleaned_name == asset_name {
            if expected_hash.eq_ignore_ascii_case(&actual) {
                return Ok(actual);
            }
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "SHA-256 mismatch for `{asset_name}`: expected {expected_hash}, got {actual}"
                ),
            ));
        }
    }
    Err(CliError::new(
        DeployErrorCode::AssetVerificationFailed,
        format!("Asset `{asset_name}` not found in SHA256SUMS"),
    ))
}

/// Verify a Sigstore bundle JSON (`.sigstore.json`) against `payload` and `expected_repository`
/// using the embedded Sigstore Public Good trust root.
pub fn verify_sigstore_bundle(
    bundle_bytes: &[u8],
    payload: &[u8],
    expected_repository: &str,
) -> CliResult<()> {
    let trust_root = SigstoreTrustRoot::embedded_public_good()?;
    verify_sigstore_bundle_with_root(bundle_bytes, payload, expected_repository, &trust_root)
}

/// Verify a Sigstore bundle JSON against an explicit `SigstoreTrustRoot`.
/// NEVER accepts untrusted bundle-supplied `publicKey.rawBytes`!
pub fn verify_sigstore_bundle_with_root(
    bundle_bytes: &[u8],
    payload: &[u8],
    expected_repository: &str,
    trust_root: &SigstoreTrustRoot,
) -> CliResult<()> {
    let bundle: Value = serde_json::from_slice(bundle_bytes).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid Sigstore bundle JSON: {e}"),
        )
    })?;

    let msg_sig = bundle.get("messageSignature").ok_or_else(|| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "Sigstore bundle missing `messageSignature`",
        )
    })?;

    let payload_sha256_bytes = {
        let mut h = Sha256::new();
        h.update(payload);
        h.finalize().to_vec()
    };
    let payload_sha256_hex = hex::encode(&payload_sha256_bytes);

    // 1. Check optional messageDigest matches payload SHA-256.
    if let Some(digest_b64) = msg_sig
        .get("messageDigest")
        .and_then(|d| d.get("digest"))
        .and_then(Value::as_str)
    {
        let expected_digest = BASE64.decode(digest_b64).map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!("Invalid base64 messageDigest in Sigstore bundle: {e}"),
            )
        })?;
        if expected_digest != payload_sha256_bytes {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "Sigstore bundle messageDigest does not match downloaded payload",
            ));
        }
    }

    let sig_b64 = msg_sig
        .get("signature")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "Sigstore bundle missing `messageSignature.signature`",
            )
        })?;
    let signature = BASE64.decode(sig_b64).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid base64 signature in Sigstore bundle: {e}"),
        )
    })?;

    let vm = bundle.get("verificationMaterial").ok_or_else(|| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "Sigstore bundle missing `verificationMaterial`",
        )
    })?;

    // 2. Extract X.509 certificate chain (leaf + optional intermediates).
    // Strictly refuse untrusted `publicKey` fallback!
    let cert_chain_der = extract_bundle_cert_chain(vm)?;
    let leaf_der = &cert_chain_der[0];
    let leaf_cert = ParsedX509::parse(leaf_der)?;

    // 3. Verify full X.509 certificate chain up to an embedded trusted Fulcio CA root.
    verify_cert_chain_against_trust_root(&cert_chain_der, &trust_root.fulcio_ca_certs_der)?;

    // 4. Strictly verify leaf X.509 SAN URI and Fulcio OIDC Issuer extensions.
    let expected_prefix = format!("https://github.com/{expected_repository}/.github/workflows/");
    let san_ok = leaf_cert
        .san_uris
        .iter()
        .any(|uri| uri.starts_with(&expected_prefix));
    if !san_ok {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!(
                "Fulcio leaf certificate SAN URI does not match `{expected_prefix}*` (found {:?})",
                leaf_cert.san_uris
            ),
        ));
    }

    let issuer_ok = leaf_cert
        .fulcio_oidc_issuer
        .as_deref()
        .is_some_and(|iss| iss == GITHUB_ACTIONS_OIDC_ISSUER);
    if !issuer_ok {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!(
                "Fulcio leaf certificate OIDC issuer extension (1.3.6.1.4.1.57264.1.1/.1.8) does not match `{GITHUB_ACTIONS_OIDC_ISSUER}` (found {:?})",
                leaf_cert.fulcio_oidc_issuer
            ),
        ));
    }

    // 5. Verify message signature over `payload` using leaf certificate's public key.
    verify_signature_with_spki(&leaf_cert.spki, payload, &signature)?;

    // 6. Cryptographically verify Rekor transparency log entry SET & hashedrekord binding.
    let tlog_entries = vm
        .get("tlogEntries")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "Sigstore bundle missing transparency log entry (`tlogEntries`)",
            )
        })?;

    let mut verified_tlog = false;
    let mut last_tlog_err = String::new();
    for entry in tlog_entries {
        match verify_rekor_tlog_entry(entry, &payload_sha256_hex, leaf_der, &trust_root.rekor_keys)
        {
            Ok(()) => {
                verified_tlog = true;
                break;
            }
            Err(e) => {
                last_tlog_err = e.message;
            }
        }
    }
    if !verified_tlog {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Rekor transparency log verification failed: {last_tlog_err}"),
        ));
    }

    Ok(())
}

/// Full release compose verification: YAML topology + SHA256SUMS + Sigstore signature (unless `--allow-unsigned`).
pub fn verify_compose_release(
    compose_bytes: &[u8],
    sums_text: &str,
    sigstore_bundle: Option<&[u8]>,
    expected_repository: &str,
    allow_unsigned: bool,
) -> CliResult<String> {
    let compose_text = std::str::from_utf8(compose_bytes).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("compose.yaml is not valid UTF-8: {e}"),
        )
    })?;
    validate_compose_yaml(compose_text)?;
    let digest = verify_sha256_sums(sums_text, "compose.yaml", compose_bytes)?;

    if !allow_unsigned {
        let bundle = sigstore_bundle.ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "Missing Sigstore signature bundle (pass `--allow-unsigned` to explicitly bypass verification).",
            )
        })?;
        verify_sigstore_bundle(bundle, compose_bytes, expected_repository)?;
    }

    Ok(digest)
}

/// Verify any release artifact (such as staged CLI binary) with SHA256SUMS + Sigstore bundle.
pub fn verify_binary_release(
    asset_name: &str,
    payload: &[u8],
    sums_text: &str,
    sigstore_bundle: Option<&[u8]>,
    expected_repository: &str,
    allow_unsigned: bool,
) -> CliResult<String> {
    let digest = verify_sha256_sums(sums_text, asset_name, payload)?;
    if !allow_unsigned {
        let bundle = sigstore_bundle.ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!("Missing Sigstore signature bundle for `{asset_name}`."),
            )
        })?;
        verify_sigstore_bundle(bundle, payload, expected_repository)?;
    }
    Ok(digest)
}

fn extract_bundle_cert_chain(vm: &Value) -> CliResult<Vec<Vec<u8>>> {
    let mut chain = Vec::new();
    if let Some(certs) = vm
        .get("x509CertificateChain")
        .and_then(|c| c.get("certificates"))
        .and_then(Value::as_array)
    {
        for c in certs {
            if let Some(b64) = c.get("rawBytes").and_then(Value::as_str) {
                let der = BASE64.decode(b64).map_err(|e| {
                    CliError::new(
                        DeployErrorCode::AssetVerificationFailed,
                        format!("Invalid base64 certificate in x509CertificateChain: {e}"),
                    )
                })?;
                chain.push(der);
            }
        }
    } else if let Some(b64) = vm
        .get("certificate")
        .and_then(|c| c.get("rawBytes"))
        .and_then(Value::as_str)
    {
        let der = BASE64.decode(b64).map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!("Invalid base64 leaf certificate in bundle: {e}"),
            )
        })?;
        chain.push(der);
    }

    if chain.is_empty() {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "Sigstore bundle missing Fulcio X.509 certificate chain (`certificate` / `x509CertificateChain`); untrusted bare public keys are strictly forbidden.",
        ));
    }
    Ok(chain)
}

/// Verify that `cert_chain_der[0]` chains cryptographically to one of `trusted_ca_certs_der`.
fn verify_cert_chain_against_trust_root(
    cert_chain_der: &[Vec<u8>],
    trusted_ca_certs_der: &[Vec<u8>],
) -> CliResult<()> {
    let trusted_certs: Vec<ParsedX509> = trusted_ca_certs_der
        .iter()
        .filter_map(|der| ParsedX509::parse(der).ok())
        .collect();
    if trusted_certs.is_empty() {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "No valid trusted Fulcio CA certificates available",
        ));
    }

    let mut parsed_chain = Vec::with_capacity(cert_chain_der.len());
    for der in cert_chain_der {
        parsed_chain.push(ParsedX509::parse(der)?);
    }

    // Walk up the chain: every cert must be signed by either the next cert in the chain
    // or directly by a trusted CA certificate in the embedded trust root.
    let mut current = parsed_chain[0].clone();
    let mut remaining_intermediates: Vec<ParsedX509> = parsed_chain.into_iter().skip(1).collect();

    for _depth in 0..8 {
        // 1. Check if `current` is directly signed by any trusted CA cert (root or pinned intermediate).
        for ca in &trusted_certs {
            if ca.is_ca
                && current.issuer_der == ca.subject_der
                && verify_x509_signature(&current, &ca.spki).is_ok()
            {
                return Ok(());
            }
        }

        // 2. Otherwise find the signing intermediate in the bundle chain.
        let pos = remaining_intermediates.iter().position(|cand| {
            cand.is_ca
                && current.issuer_der == cand.subject_der
                && verify_x509_signature(&current, &cand.spki).is_ok()
        });
        match pos {
            Some(idx) => {
                current = remaining_intermediates.remove(idx);
            }
            None => {
                return Err(CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    "X.509 certificate chain does not terminate in a trusted Fulcio CA root",
                ));
            }
        }
    }

    Err(CliError::new(
        DeployErrorCode::AssetVerificationFailed,
        "X.509 certificate chain exceeded maximum depth without reaching trusted Fulcio CA",
    ))
}

/// Verify a single Rekor transparency log entry:
/// 1. Check `inclusionPromise.signedEntryTimestamp` (SET) against trusted Rekor public key over RFC 8785 canonical JSON.
/// 2. Check `canonicalizedBody` (`hashedrekord`) digest matches `expected_payload_sha256_hex` and certificate matches `leaf_der`.
fn verify_rekor_tlog_entry(
    entry: &Value,
    expected_payload_sha256_hex: &str,
    leaf_der: &[u8],
    rekor_keys: &[(String, Vec<u8>)],
) -> CliResult<()> {
    let body_b64 = entry
        .get("canonicalizedBody")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "tlogEntry missing `canonicalizedBody`",
            )
        })?;
    let integrated_time = entry
        .get("integratedTime")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "tlogEntry missing numeric `integratedTime`",
            )
        })?;
    let log_index = entry
        .get("logIndex")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "tlogEntry missing numeric `logIndex`",
            )
        })?;

    let log_id_b64 = entry
        .get("logId")
        .and_then(|l| l.get("keyId"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "tlogEntry missing `logId.keyId`",
            )
        })?;
    let log_id_bytes = BASE64.decode(log_id_b64).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid base64 logId.keyId: {e}"),
        )
    })?;
    let log_id_hex = hex::encode(&log_id_bytes);

    let set_b64 = entry
        .get("inclusionPromise")
        .and_then(|p| p.get("signedEntryTimestamp"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "tlogEntry missing `inclusionPromise.signedEntryTimestamp`",
            )
        })?;
    let set_sig = BASE64.decode(set_b64).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid base64 signedEntryTimestamp: {e}"),
        )
    })?;

    // Find matching trusted Rekor public key by `log_id_hex`.
    let (_, rekor_spki_der) = rekor_keys
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(&log_id_hex))
        .ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!("Rekor logId `{log_id_hex}` is not in the embedded Sigstore trust root"),
            )
        })?;

    // RFC 8785 (JCS) canonical JSON payload signed by Rekor SET:
    // Keys sorted alphabetically: `body`, `integratedTime`, `logID`, `logIndex`.
    let canonical_payload = format!(
        r#"{{"body":{},"integratedTime":{},"logID":{},"logIndex":{}}}"#,
        serde_json::to_string(body_b64).unwrap_or_default(),
        integrated_time,
        serde_json::to_string(&log_id_hex).unwrap_or_default(),
        log_index
    );

    let rekor_spki = ParsedSpki::parse(rekor_spki_der)?;
    verify_signature_with_spki(&rekor_spki, canonical_payload.as_bytes(), &set_sig).map_err(|_| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "Rekor inclusionPromise signedEntryTimestamp (SET) cryptographic verification failed",
        )
    })?;

    // Decode `canonicalizedBody` and verify hashedrekord digest & leaf cert binding.
    let body_bytes = BASE64.decode(body_b64).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid base64 canonicalizedBody: {e}"),
        )
    })?;
    let body_json: Value = serde_json::from_slice(&body_bytes).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid JSON in Rekor canonicalizedBody: {e}"),
        )
    })?;

    let logged_hash = body_json
        .get("spec")
        .and_then(|s| s.get("data"))
        .and_then(|d| d.get("hash"))
        .and_then(|h| h.get("value"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "Rekor logEntry missing `spec.data.hash.value`",
            )
        })?;
    if !logged_hash.eq_ignore_ascii_case(expected_payload_sha256_hex) {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!(
                "Rekor logEntry digest `{logged_hash}` does not match payload SHA-256 `{expected_payload_sha256_hex}`"
            ),
        ));
    }

    // Verify Rekor logEntry signing certificate matches the bundle's leaf certificate.
    let logged_cert_b64 = body_json
        .get("spec")
        .and_then(|s| s.get("signature"))
        .and_then(|sig| sig.get("publicKey"))
        .and_then(|pk| pk.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "Rekor logEntry missing `spec.signature.publicKey.content`",
            )
        })?;
    let logged_cert_raw = BASE64.decode(logged_cert_b64).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid base64 certificate in Rekor logEntry: {e}"),
        )
    })?;
    let logged_cert_der = if logged_cert_raw.starts_with(b"-----BEGIN CERTIFICATE-----") {
        decode_pem_cert(&logged_cert_raw)?
    } else {
        logged_cert_raw
    };
    if logged_cert_der != leaf_der {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "Rekor logEntry certificate does not match Sigstore bundle leaf certificate",
        ));
    }

    Ok(())
}

fn decode_pem_cert(pem_bytes: &[u8]) -> CliResult<Vec<u8>> {
    let text = std::str::from_utf8(pem_bytes).map_err(|_| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "Invalid UTF-8 in Rekor PEM certificate",
        )
    })?;
    let begin = "-----BEGIN CERTIFICATE-----";
    let end = "-----END CERTIFICATE-----";
    let start = text.find(begin).ok_or_else(|| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "Missing BEGIN CERTIFICATE in Rekor logEntry",
        )
    })? + begin.len();
    let stop = text.find(end).ok_or_else(|| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "Missing END CERTIFICATE in Rekor logEntry",
        )
    })?;
    let b64: String = text[start..stop]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    BASE64.decode(b64).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid base64 in Rekor PEM certificate: {e}"),
        )
    })
}

// ============================================================================
// Strict Zero-Dependency RFC 5280 ASN.1/DER X.509 & SPKI Parser + ring Verifier
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SigAlg {
    EcdsaP256Sha256,
    EcdsaP384Sha384,
    Ed25519,
}

#[derive(Debug, Clone)]
struct ParsedSpki {
    alg: SigAlg,
    public_key_bytes: Vec<u8>,
}

impl ParsedSpki {
    fn parse(spki_der: &[u8]) -> CliResult<Self> {
        let (tlv, _) = read_tlv(spki_der)?;
        if tlv.tag != 0x30 {
            return Err(der_err("SPKI must be a SEQUENCE"));
        }
        let (alg_tlv, rest) = read_tlv(tlv.value)?;
        if alg_tlv.tag != 0x30 {
            return Err(der_err("SPKI algorithm must be a SEQUENCE"));
        }
        let (oid_tlv, alg_params) = read_tlv(alg_tlv.value)?;
        if oid_tlv.tag != 0x06 {
            return Err(der_err("SPKI algorithm missing OID"));
        }
        let (pk_tlv, _) = read_tlv(rest)?;
        if pk_tlv.tag != 0x03 || pk_tlv.value.is_empty() || pk_tlv.value[0] != 0x00 {
            return Err(der_err("SPKI publicKey must be a byte-aligned BIT STRING"));
        }
        let public_key_bytes = pk_tlv.value[1..].to_vec();

        let alg = if oid_tlv.value == OID_ED25519 {
            SigAlg::Ed25519
        } else if oid_tlv.value == OID_EC_PUBLIC_KEY {
            let (curve_tlv, _) = read_tlv(alg_params)?;
            if curve_tlv.tag != 0x06 {
                return Err(der_err("EC SPKI missing curve OID"));
            }
            if curve_tlv.value == OID_SECP256R1 {
                SigAlg::EcdsaP256Sha256
            } else if curve_tlv.value == OID_SECP384R1 {
                SigAlg::EcdsaP384Sha384
            } else {
                return Err(der_err("Unsupported EC curve in SPKI"));
            }
        } else {
            return Err(der_err("Unsupported public key algorithm in SPKI"));
        };

        Ok(Self {
            alg,
            public_key_bytes,
        })
    }
}

#[derive(Debug, Clone)]
struct ParsedX509 {
    tbs_raw: Vec<u8>,
    sig_alg: SigAlg,
    signature_bytes: Vec<u8>,
    issuer_der: Vec<u8>,
    subject_der: Vec<u8>,
    spki: ParsedSpki,
    is_ca: bool,
    san_uris: Vec<String>,
    fulcio_oidc_issuer: Option<String>,
}

impl ParsedX509 {
    fn parse(der: &[u8]) -> CliResult<Self> {
        let (cert_seq, trailing) = read_tlv(der)?;
        if cert_seq.tag != 0x30 || !trailing.is_empty() {
            return Err(der_err("X.509 certificate must be a single DER SEQUENCE"));
        }

        // 1. TBSCertificate
        let (tbs_tlv, rest) = read_tlv(cert_seq.value)?;
        if tbs_tlv.tag != 0x30 {
            return Err(der_err("TBSCertificate must be a SEQUENCE"));
        }
        let tbs_raw = tbs_tlv.full.to_vec();

        // 2. signatureAlgorithm
        let (sig_alg_tlv, rest) = read_tlv(rest)?;
        let sig_alg = parse_sig_alg_id(&sig_alg_tlv)?;

        // 3. signatureValue (BIT STRING)
        let (sig_val_tlv, _) = read_tlv(rest)?;
        if sig_val_tlv.tag != 0x03 || sig_val_tlv.value.is_empty() || sig_val_tlv.value[0] != 0x00 {
            return Err(der_err("X.509 signatureValue must be a BIT STRING"));
        }
        let signature_bytes = sig_val_tlv.value[1..].to_vec();

        // Parse TBSCertificate fields.
        let mut cursor = tbs_tlv.value;
        // Optional [0] EXPLICIT version
        let (first, after_first) = read_tlv(cursor)?;
        if first.tag == 0xA0 {
            cursor = after_first;
        }
        // serialNumber (INTEGER)
        let (_, next) = read_tlv(cursor)?;
        cursor = next;
        // signature AlgorithmIdentifier
        let (_, next) = read_tlv(cursor)?;
        cursor = next;
        // issuer Name
        let (issuer_tlv, next) = read_tlv(cursor)?;
        let issuer_der = issuer_tlv.full.to_vec();
        cursor = next;
        // validity
        let (_, next) = read_tlv(cursor)?;
        cursor = next;
        // subject Name
        let (subject_tlv, next) = read_tlv(cursor)?;
        let subject_der = subject_tlv.full.to_vec();
        cursor = next;
        // subjectPublicKeyInfo
        let (spki_tlv, mut next) = read_tlv(cursor)?;
        let spki = ParsedSpki::parse(spki_tlv.full)?;

        let mut is_ca = false;
        let mut san_uris = Vec::new();
        let mut fulcio_oidc_issuer = None;

        // Optional fields: [1] issuerUniqueID, [2] subjectUniqueID, [3] extensions
        while !next.is_empty() {
            let (opt_tlv, rest_opt) = read_tlv(next)?;
            next = rest_opt;
            if opt_tlv.tag == 0xA3 {
                let (exts_seq, _) = read_tlv(opt_tlv.value)?;
                if exts_seq.tag != 0x30 {
                    return Err(der_err("X.509 extensions must be a SEQUENCE"));
                }
                let mut ext_cursor = exts_seq.value;
                while !ext_cursor.is_empty() {
                    let (ext_tlv, ext_rest) = read_tlv(ext_cursor)?;
                    ext_cursor = ext_rest;
                    if ext_tlv.tag != 0x30 {
                        continue;
                    }
                    let (oid_tlv, mut f_rest) = read_tlv(ext_tlv.value)?;
                    if oid_tlv.tag != 0x06 {
                        continue;
                    }
                    let (maybe_crit, after_maybe) = read_tlv(f_rest)?;
                    let extn_value_tlv = if maybe_crit.tag == 0x01 {
                        let (val, _) = read_tlv(after_maybe)?;
                        val
                    } else {
                        f_rest = after_maybe;
                        let _ = f_rest;
                        maybe_crit
                    };
                    if extn_value_tlv.tag != 0x04 {
                        continue;
                    }
                    let val = extn_value_tlv.value;

                    if oid_tlv.value == OID_BASIC_CONSTRAINTS {
                        if let Ok((bc_seq, _)) = read_tlv(val)
                            && bc_seq.tag == 0x30
                            && !bc_seq.value.is_empty()
                            && let Ok((ca_bool, _)) = read_tlv(bc_seq.value)
                            && ca_bool.tag == 0x01
                            && ca_bool.value == [0xFF]
                        {
                            is_ca = true;
                        }
                    } else if oid_tlv.value == OID_SAN {
                        if let Ok((san_seq, _)) = read_tlv(val)
                            && san_seq.tag == 0x30
                        {
                            let mut sc = san_seq.value;
                            while !sc.is_empty() {
                                if let Ok((gn, rest_gn)) = read_tlv(sc) {
                                    sc = rest_gn;
                                    // [6] uniformResourceIdentifier (IA5String, context primitive tag 0x86)
                                    if gn.tag == 0x86
                                        && let Ok(uri) = std::str::from_utf8(gn.value)
                                    {
                                        san_uris.push(uri.to_owned());
                                    }
                                } else {
                                    break;
                                }
                            }
                        }
                    } else if oid_tlv.value == OID_FULCIO_ISSUER_V2 {
                        // v2 stores DER UTF8String (0x0C) inside OCTET STRING
                        if let Ok((inner, _)) = read_tlv(val)
                            && matches!(inner.tag, 0x0C | 0x16)
                            && let Ok(s) = std::str::from_utf8(inner.value)
                        {
                            fulcio_oidc_issuer = Some(s.to_owned());
                        }
                    } else if oid_tlv.value == OID_FULCIO_ISSUER_V1 && fulcio_oidc_issuer.is_none()
                    {
                        // v1 stores raw UTF-8/IA5String bytes directly inside OCTET STRING
                        if let Ok(s) = std::str::from_utf8(val) {
                            fulcio_oidc_issuer = Some(s.to_owned());
                        }
                    }
                }
            }
        }

        Ok(Self {
            tbs_raw,
            sig_alg,
            signature_bytes,
            issuer_der,
            subject_der,
            spki,
            is_ca,
            san_uris,
            fulcio_oidc_issuer,
        })
    }
}

fn verify_x509_signature(cert: &ParsedX509, issuer_spki: &ParsedSpki) -> CliResult<()> {
    let alg: &'static dyn ring::signature::VerificationAlgorithm =
        match (cert.sig_alg, issuer_spki.alg) {
            (SigAlg::EcdsaP256Sha256, SigAlg::EcdsaP256Sha256) => &ECDSA_P256_SHA256_ASN1,
            (SigAlg::EcdsaP384Sha384, SigAlg::EcdsaP384Sha384) => &ECDSA_P384_SHA384_ASN1,
            (SigAlg::Ed25519, SigAlg::Ed25519) => &ED25519,
            _ => {
                return Err(CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    "X.509 certificate signature algorithm does not match issuer public key",
                ));
            }
        };
    let verifier = UnparsedPublicKey::new(alg, &issuer_spki.public_key_bytes);
    verifier
        .verify(&cert.tbs_raw, &cert.signature_bytes)
        .map_err(|_| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "X.509 certificate chain signature verification failed",
            )
        })
}

fn verify_signature_with_spki(spki: &ParsedSpki, msg: &[u8], sig: &[u8]) -> CliResult<()> {
    let alg: &'static dyn ring::signature::VerificationAlgorithm = match spki.alg {
        SigAlg::EcdsaP256Sha256 => &ECDSA_P256_SHA256_ASN1,
        SigAlg::EcdsaP384Sha384 => &ECDSA_P384_SHA384_ASN1,
        SigAlg::Ed25519 => &ED25519,
    };
    let verifier = UnparsedPublicKey::new(alg, &spki.public_key_bytes);
    verifier.verify(msg, sig).map_err(|_| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            "Sigstore cryptographic signature verification failed",
        )
    })
}

fn parse_sig_alg_id(tlv: &DerTlv<'_>) -> CliResult<SigAlg> {
    if tlv.tag != 0x30 {
        return Err(der_err("AlgorithmIdentifier must be a SEQUENCE"));
    }
    let (oid, _) = read_tlv(tlv.value)?;
    if oid.tag != 0x06 {
        return Err(der_err("AlgorithmIdentifier missing OID"));
    }
    if oid.value == OID_ECDSA_SHA256 {
        Ok(SigAlg::EcdsaP256Sha256)
    } else if oid.value == OID_ECDSA_SHA384 {
        Ok(SigAlg::EcdsaP384Sha384)
    } else if oid.value == OID_ED25519 {
        Ok(SigAlg::Ed25519)
    } else {
        Err(der_err("Unsupported X.509 signature algorithm OID"))
    }
}

struct DerTlv<'a> {
    tag: u8,
    value: &'a [u8],
    full: &'a [u8],
}

fn read_tlv(input: &[u8]) -> CliResult<(DerTlv<'_>, &[u8])> {
    if input.len() < 2 {
        return Err(der_err("Truncated DER TLV"));
    }
    let tag = input[0];
    let len_byte = input[1];
    let (len, header_len) = if len_byte & 0x80 == 0 {
        (len_byte as usize, 2usize)
    } else {
        let count = (len_byte & 0x7F) as usize;
        if count == 0 || count > 4 || input.len() < 2 + count {
            return Err(der_err("Invalid DER length encoding"));
        }
        let mut l = 0usize;
        for &b in &input[2..2 + count] {
            l = (l << 8) | (b as usize);
        }
        (l, 2 + count)
    };
    let end = header_len
        .checked_add(len)
        .ok_or_else(|| der_err("DER length overflow"))?;
    if input.len() < end {
        return Err(der_err("DER value exceeds buffer length"));
    }
    Ok((
        DerTlv {
            tag,
            value: &input[header_len..end],
            full: &input[..end],
        },
        &input[end..],
    ))
}

fn der_err(msg: &str) -> CliError {
    CliError::new(
        DeployErrorCode::AssetVerificationFailed,
        format!("Invalid X.509 DER: {msg}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::generate_dual_container_compose;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        let len = content.len();
        if len < 0x80 {
            out.push(len as u8);
        } else if len <= 0xFF {
            out.push(0x81);
            out.push(len as u8);
        } else {
            out.push(0x82);
            out.push((len >> 8) as u8);
            out.push((len & 0xFF) as u8);
        }
        out.extend_from_slice(content);
        out
    }

    fn der_seq(items: &[&[u8]]) -> Vec<u8> {
        let mut body = Vec::new();
        for item in items {
            body.extend_from_slice(item);
        }
        der_tlv(0x30, &body)
    }

    fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
        let mut content = Vec::with_capacity(bytes.len() + 1);
        content.push(0x00);
        content.extend_from_slice(bytes);
        der_tlv(0x03, &content)
    }

    fn der_p256_spki(uncompressed_pubkey: &[u8]) -> Vec<u8> {
        let alg = der_seq(&[
            &der_tlv(0x06, OID_EC_PUBLIC_KEY),
            &der_tlv(0x06, OID_SECP256R1),
        ]);
        der_seq(&[&alg, &der_bit_string(uncompressed_pubkey)])
    }

    fn der_name(cn: &str) -> Vec<u8> {
        let oid_cn = der_tlv(0x06, &[0x55, 0x04, 0x03]);
        let val = der_tlv(0x0C, cn.as_bytes());
        let atv = der_seq(&[&oid_cn, &val]);
        let rdn = der_tlv(0x31, &atv);
        der_seq(&[&rdn])
    }

    fn build_test_cert(
        subject_cn: &str,
        issuer_cn: &str,
        subject_pubkey: &[u8],
        signer: &EcdsaKeyPair,
        is_ca: bool,
        san_uri: Option<&str>,
        oidc_issuer: Option<&str>,
    ) -> Vec<u8> {
        let rng = SystemRandom::new();
        let version = der_tlv(0xA0, &der_tlv(0x02, &[0x02])); // v3
        let serial = der_tlv(0x02, &[0x01]);
        let sig_alg = der_seq(&[&der_tlv(0x06, OID_ECDSA_SHA256)]);
        let issuer = der_name(issuer_cn);
        let validity = der_seq(&[
            &der_tlv(0x17, b"260101000000Z"),
            &der_tlv(0x17, b"270101000000Z"),
        ]);
        let subject = der_name(subject_cn);
        let spki = der_p256_spki(subject_pubkey);

        let mut ext_list = Vec::new();
        if is_ca {
            let bc = der_seq(&[&der_tlv(0x01, &[0xFF])]);
            ext_list.push(der_seq(&[
                &der_tlv(0x06, OID_BASIC_CONSTRAINTS),
                &der_tlv(0x04, &bc),
            ]));
        }
        if let Some(uri) = san_uri {
            let san_seq = der_seq(&[&der_tlv(0x86, uri.as_bytes())]);
            ext_list.push(der_seq(&[
                &der_tlv(0x06, OID_SAN),
                &der_tlv(0x04, &san_seq),
            ]));
        }
        if let Some(iss) = oidc_issuer {
            let v2_val = der_tlv(0x0C, iss.as_bytes());
            ext_list.push(der_seq(&[
                &der_tlv(0x06, OID_FULCIO_ISSUER_V2),
                &der_tlv(0x04, &v2_val),
            ]));
        }

        let ext_refs: Vec<&[u8]> = ext_list.iter().map(Vec::as_slice).collect();
        let exts = der_tlv(0xA3, &der_seq(&ext_refs));

        let tbs = der_seq(&[
            &version, &serial, &sig_alg, &issuer, &validity, &subject, &spki, &exts,
        ]);
        let sig = signer.sign(&rng, &tbs).unwrap();
        der_seq(&[&tbs, &sig_alg, &der_bit_string(sig.as_ref())])
    }

    fn build_signed_bundle(
        payload: &[u8],
        leaf_der: &[u8],
        leaf_kp: &EcdsaKeyPair,
        rekor_kp: &EcdsaKeyPair,
        rekor_log_id_bytes: &[u8],
        override_body_hash: Option<&str>,
        tamper_set: bool,
    ) -> Vec<u8> {
        let rng = SystemRandom::new();
        let sig = leaf_kp.sign(&rng, payload).unwrap();
        let mut h = Sha256::new();
        h.update(payload);
        let digest_bytes = h.finalize();
        let digest_hex = override_body_hash
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| hex::encode(digest_bytes));

        let body_json = serde_json::json!({
            "apiVersion": "0.0.1",
            "kind": "hashedrekord",
            "spec": {
                "data": { "hash": { "algorithm": "sha256", "value": digest_hex } },
                "signature": {
                    "content": BASE64.encode(sig.as_ref()),
                    "publicKey": { "content": BASE64.encode(leaf_der) }
                }
            }
        });
        let body_b64 = BASE64.encode(serde_json::to_vec(&body_json).unwrap());
        let log_id_hex = hex::encode(rekor_log_id_bytes);
        let canonical = format!(
            r#"{{"body":{},"integratedTime":1766390000,"logID":{},"logIndex":42}}"#,
            serde_json::to_string(&body_b64).unwrap(),
            serde_json::to_string(&log_id_hex).unwrap()
        );
        let mut set_sig = rekor_kp
            .sign(&rng, canonical.as_bytes())
            .unwrap()
            .as_ref()
            .to_vec();
        if tamper_set {
            let last = set_sig.len() - 1;
            set_sig[last] ^= 0xFF;
        }

        serde_json::to_vec(&serde_json::json!({
            "mediaType": "application/vnd.dev.sigstore.bundle+json;version=0.2",
            "verificationMaterial": {
                "x509CertificateChain": {
                    "certificates": [{ "rawBytes": BASE64.encode(leaf_der) }]
                },
                "tlogEntries": [{
                    "logIndex": "42",
                    "logId": { "keyId": BASE64.encode(rekor_log_id_bytes) },
                    "integratedTime": "1766390000",
                    "canonicalizedBody": body_b64,
                    "inclusionPromise": {
                        "signedEntryTimestamp": BASE64.encode(&set_sig)
                    }
                }]
            },
            "messageSignature": {
                "messageDigest": {
                    "algorithm": "SHA2_256",
                    "digest": BASE64.encode(digest_bytes)
                },
                "signature": BASE64.encode(sig.as_ref())
            }
        }))
        .unwrap()
    }

    #[test]
    fn embedded_sigstore_public_good_trust_root_parses_and_verifies_real_fulcio_chain() {
        let root = SigstoreTrustRoot::embedded_public_good().unwrap();
        assert!(root.fulcio_ca_certs_der.len() >= 2);
        assert!(!root.rekor_keys.is_empty());
        // Verify all embedded CA certificates parse cleanly and all Rekor SPKIs parse cleanly.
        for der in &root.fulcio_ca_certs_der {
            let parsed = ParsedX509::parse(der).unwrap();
            assert!(parsed.is_ca);
        }
        for (_, spki) in &root.rekor_keys {
            let _ = ParsedSpki::parse(spki).unwrap();
        }
        // Verify real Fulcio intermediate cert chains to Fulcio root cert!
        let intermediate = &root.fulcio_ca_certs_der[1];
        let root_ca = &root.fulcio_ca_certs_der[2];
        verify_cert_chain_against_trust_root(
            std::slice::from_ref(intermediate),
            std::slice::from_ref(root_ca),
        )
        .unwrap();
    }

    #[test]
    fn verifies_full_ca_chain_san_oidc_rekor_set_and_rejects_all_forgeries() {
        let rng = SystemRandom::new();
        let ca_pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let ca_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, ca_pkcs8.as_ref(), &rng)
                .unwrap();
        let leaf_pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let leaf_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, leaf_pkcs8.as_ref(), &rng)
                .unwrap();
        let rekor_pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let rekor_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, rekor_pkcs8.as_ref(), &rng)
                .unwrap();

        let ca_der = build_test_cert(
            "Fulcio Test Root CA",
            "Fulcio Test Root CA",
            ca_kp.public_key().as_ref(),
            &ca_kp,
            true,
            None,
            None,
        );
        let leaf_der = build_test_cert(
            "BotSeat Release Leaf",
            "Fulcio Test Root CA",
            leaf_kp.public_key().as_ref(),
            &ca_kp,
            false,
            Some(
                "https://github.com/jingyi0605/BotSeat/.github/workflows/release.yml@refs/tags/v1.0.0",
            ),
            Some(GITHUB_ACTIONS_OIDC_ISSUER),
        );
        let rekor_spki_der = der_p256_spki(rekor_kp.public_key().as_ref());
        let rekor_log_id = {
            let mut h = Sha256::new();
            h.update(&rekor_spki_der);
            h.finalize().to_vec()
        };

        let trust_root = SigstoreTrustRoot {
            fulcio_ca_certs_der: vec![ca_der],
            rekor_keys: vec![(hex::encode(&rekor_log_id), rekor_spki_der)],
        };

        let compose = generate_dual_container_compose("ghcr.io/jingyi0605");
        let payload = compose.as_bytes();

        // 1. Valid bundle succeeds.
        let valid = build_signed_bundle(
            payload,
            &leaf_der,
            &leaf_kp,
            &rekor_kp,
            &rekor_log_id,
            None,
            false,
        );
        verify_sigstore_bundle_with_root(&valid, payload, "jingyi0605/BotSeat", &trust_root)
            .unwrap();

        // 2. Rejects untrusted bare `publicKey.rawBytes` bundle (P0-1 regression check!).
        let bare_pk_bundle = serde_json::to_vec(&serde_json::json!({
            "verificationMaterial": {
                "publicKey": { "rawBytes": BASE64.encode(leaf_kp.public_key().as_ref()) },
                "tlogEntries": [{ "logIndex": "1" }]
            },
            "messageSignature": { "signature": BASE64.encode(b"fake") }
        }))
        .unwrap();
        let err = verify_sigstore_bundle_with_root(
            &bare_pk_bundle,
            payload,
            "jingyi0605/BotSeat",
            &trust_root,
        )
        .unwrap_err();
        assert_eq!(err.code, DeployErrorCode::AssetVerificationFailed);
        assert_eq!(err.exit_code(), 1);

        // 3. Rejects self-signed untrusted leaf cert.
        let rogue_leaf = build_test_cert(
            "Rogue Self-Signed",
            "Rogue Self-Signed",
            leaf_kp.public_key().as_ref(),
            &leaf_kp,
            false,
            Some("https://github.com/jingyi0605/BotSeat/.github/workflows/release.yml"),
            Some(GITHUB_ACTIONS_OIDC_ISSUER),
        );
        let self_signed = build_signed_bundle(
            payload,
            &rogue_leaf,
            &leaf_kp,
            &rekor_kp,
            &rekor_log_id,
            None,
            false,
        );
        assert!(
            verify_sigstore_bundle_with_root(
                &self_signed,
                payload,
                "jingyi0605/BotSeat",
                &trust_root
            )
            .is_err()
        );

        // 4. Rejects wrong repository in SAN URI.
        assert!(
            verify_sigstore_bundle_with_root(&valid, payload, "evil/OtherRepo", &trust_root)
                .is_err()
        );

        // 5. Rejects missing/wrong Fulcio OIDC issuer extension.
        let wrong_issuer_leaf = build_test_cert(
            "Wrong OIDC",
            "Fulcio Test Root CA",
            leaf_kp.public_key().as_ref(),
            &ca_kp,
            false,
            Some("https://github.com/jingyi0605/BotSeat/.github/workflows/release.yml"),
            Some("https://accounts.google.com"),
        );
        let wrong_iss_bundle = build_signed_bundle(
            payload,
            &wrong_issuer_leaf,
            &leaf_kp,
            &rekor_kp,
            &rekor_log_id,
            None,
            false,
        );
        assert!(
            verify_sigstore_bundle_with_root(
                &wrong_iss_bundle,
                payload,
                "jingyi0605/BotSeat",
                &trust_root
            )
            .is_err()
        );

        // 6. Rejects forged Rekor SET signature.
        let forged_set = build_signed_bundle(
            payload,
            &leaf_der,
            &leaf_kp,
            &rekor_kp,
            &rekor_log_id,
            None,
            true,
        );
        assert!(
            verify_sigstore_bundle_with_root(
                &forged_set,
                payload,
                "jingyi0605/BotSeat",
                &trust_root
            )
            .is_err()
        );

        // 7. Rejects tampered payload.
        let tampered = format!("{compose}\n# tampered\n");
        assert!(
            verify_sigstore_bundle_with_root(
                &valid,
                tampered.as_bytes(),
                "jingyi0605/BotSeat",
                &trust_root
            )
            .is_err()
        );
    }
}
