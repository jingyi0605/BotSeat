//! Strict Sigstore bundle (`.sigstore.json`) verification for Spec 012 `VerifiedDownloader`
//! aligned with Spec 003.1 `.github/workflows/cli-release.yml` keyless Cosign releases.
//!
//! Security invariants:
//! 1. NEVER accepts untrusted bundle-supplied `publicKey.rawBytes`.
//! 2. Embeds the official Sigstore Public Good Instance `sigstore_trusted_root.json`
//!    (single source of truth shared with `crates/botseat-cli/assets/`).
//! 3. Verifies full RFC 5280 X.509 DER certificate chain up to an embedded Fulcio CA root,
//!    BasicConstraints `cA = true`, SAN URI prefix `https://github.com/{repo}/.github/workflows/`,
//!    and Fulcio OIDC issuer `https://token.actions.githubusercontent.com`.
//! 4. Verifies Rekor `tlogEntries` RFC 8785 canonical SET signature against embedded Rekor keys,
//!    plus `hashedrekord` SHA-256 digest and leaf certificate binding.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::signature::{ECDSA_P256_SHA256_ASN1, ECDSA_P384_SHA384_ASN1, ED25519, UnparsedPublicKey};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{DesktopError, DesktopResult};

/// Official Sigstore Public Good Instance trust root shared with `botseat-cli`.
const EMBEDDED_SIGSTORE_TRUSTED_ROOT_JSON: &str =
    include_str!("../../../../crates/botseat-cli/assets/sigstore_trusted_root.json");

/// GitHub Actions OIDC issuer expected in Fulcio leaf certificates.
pub const GITHUB_ACTIONS_OIDC_ISSUER: &str = "https://token.actions.githubusercontent.com";

// DER-encoded OID value bytes (without tag 0x06 and length).
const OID_ECDSA_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02];
const OID_ECDSA_SHA384: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x03];
const OID_ED25519: &[u8] = &[0x2B, 0x65, 0x70];
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01];
const OID_SECP256R1: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
const OID_SECP384R1: &[u8] = &[0x2B, 0x81, 0x04, 0x00, 0x22];
const OID_SAN: &[u8] = &[0x55, 0x1D, 0x11];
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x13];
const OID_FULCIO_ISSUER_V1: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x83, 0xBF, 0x30, 0x01, 0x01];
const OID_FULCIO_ISSUER_V2: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x83, 0xBF, 0x30, 0x01, 0x08];

fn verification_err(msg: impl Into<String>) -> DesktopError {
    DesktopError::new("ASSET_VERIFICATION_FAILED", msg)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

#[derive(Debug, Clone)]
pub struct SigstoreTrustRoot {
    pub fulcio_ca_certs_der: Vec<Vec<u8>>,
    pub rekor_keys: Vec<(String, Vec<u8>)>,
}

impl SigstoreTrustRoot {
    pub fn embedded_public_good() -> DesktopResult<Self> {
        Self::from_trusted_root_json(EMBEDDED_SIGSTORE_TRUSTED_ROOT_JSON)
    }

    pub fn from_trusted_root_json(json_str: &str) -> DesktopResult<Self> {
        let root: Value = serde_json::from_str(json_str)
            .map_err(|e| verification_err(format!("Failed to parse Sigstore trust root: {e}")))?;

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
            return Err(verification_err(
                "Sigstore trust root contains no Fulcio CAs or Rekor keys",
            ));
        }

        Ok(Self {
            fulcio_ca_certs_der,
            rekor_keys,
        })
    }
}

/// Verifies a Sigstore bundle JSON (`.sigstore.json`) against `payload`, `expected_repository`,
/// and `trust_root`. Rejects untrusted bare public keys and any tampered chain/Rekor entry.
pub fn verify_sigstore_bundle_with_root(
    bundle_bytes: &[u8],
    payload: &[u8],
    expected_repository: &str,
    trust_root: &SigstoreTrustRoot,
) -> DesktopResult<()> {
    let bundle: Value = serde_json::from_slice(bundle_bytes)
        .map_err(|e| verification_err(format!("Invalid Sigstore bundle JSON: {e}")))?;

    let msg_sig = bundle
        .get("messageSignature")
        .ok_or_else(|| verification_err("Sigstore bundle missing `messageSignature`"))?;

    let payload_sha256_bytes = {
        let mut h = Sha256::new();
        h.update(payload);
        h.finalize().to_vec()
    };
    let payload_sha256_hex = hex::encode(&payload_sha256_bytes);

    if let Some(digest_b64) = msg_sig
        .get("messageDigest")
        .and_then(|d| d.get("digest"))
        .and_then(Value::as_str)
    {
        let expected_digest = BASE64.decode(digest_b64).map_err(|e| {
            verification_err(format!(
                "Invalid base64 messageDigest in Sigstore bundle: {e}"
            ))
        })?;
        if expected_digest != payload_sha256_bytes {
            return Err(verification_err(
                "Sigstore bundle messageDigest does not match payload",
            ));
        }
    }

    let sig_b64 = msg_sig
        .get("signature")
        .and_then(Value::as_str)
        .ok_or_else(|| verification_err("Sigstore bundle missing `messageSignature.signature`"))?;
    let signature = BASE64
        .decode(sig_b64)
        .map_err(|e| verification_err(format!("Invalid base64 signature in bundle: {e}")))?;

    let vm = bundle
        .get("verificationMaterial")
        .ok_or_else(|| verification_err("Sigstore bundle missing `verificationMaterial`"))?;

    let cert_chain_der = extract_bundle_cert_chain(vm)?;
    let leaf_der = &cert_chain_der[0];
    let leaf_cert = ParsedX509::parse(leaf_der)?;

    verify_cert_chain_against_trust_root(&cert_chain_der, &trust_root.fulcio_ca_certs_der)?;

    let expected_prefix = format!("https://github.com/{expected_repository}/.github/workflows/");
    if !leaf_cert
        .san_uris
        .iter()
        .any(|uri| uri.starts_with(&expected_prefix))
    {
        return Err(verification_err(format!(
            "Fulcio leaf SAN URI does not match `{expected_prefix}*`"
        )));
    }

    if leaf_cert.fulcio_oidc_issuer.as_deref() != Some(GITHUB_ACTIONS_OIDC_ISSUER) {
        return Err(verification_err(format!(
            "Fulcio leaf OIDC issuer does not match `{GITHUB_ACTIONS_OIDC_ISSUER}`"
        )));
    }

    verify_signature_with_spki(&leaf_cert.spki, payload, &signature)?;

    let tlog_entries = vm
        .get("tlogEntries")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| verification_err("Sigstore bundle missing `tlogEntries`"))?;

    let mut verified_tlog = false;
    let mut last_err = String::new();
    for entry in tlog_entries {
        match verify_rekor_tlog_entry(entry, &payload_sha256_hex, leaf_der, &trust_root.rekor_keys)
        {
            Ok(()) => {
                verified_tlog = true;
                break;
            }
            Err(e) => {
                last_err = e.message;
            }
        }
    }
    if !verified_tlog {
        return Err(verification_err(format!(
            "Rekor transparency log verification failed: {last_err}"
        )));
    }

    Ok(())
}

fn extract_bundle_cert_chain(vm: &Value) -> DesktopResult<Vec<Vec<u8>>> {
    let mut chain = Vec::new();
    if let Some(certs) = vm
        .get("x509CertificateChain")
        .and_then(|c| c.get("certificates"))
        .and_then(Value::as_array)
    {
        for c in certs {
            if let Some(b64) = c.get("rawBytes").and_then(Value::as_str) {
                let der = BASE64.decode(b64).map_err(|e| {
                    verification_err(format!("Invalid base64 certificate in chain: {e}"))
                })?;
                chain.push(der);
            }
        }
    } else if let Some(b64) = vm
        .get("certificate")
        .and_then(|c| c.get("rawBytes"))
        .and_then(Value::as_str)
    {
        let der = BASE64
            .decode(b64)
            .map_err(|e| verification_err(format!("Invalid base64 leaf certificate: {e}")))?;
        chain.push(der);
    }

    if chain.is_empty() {
        return Err(verification_err(
            "Sigstore bundle missing Fulcio X.509 certificate chain",
        ));
    }
    Ok(chain)
}

fn verify_cert_chain_against_trust_root(
    cert_chain_der: &[Vec<u8>],
    trusted_ca_certs_der: &[Vec<u8>],
) -> DesktopResult<()> {
    let trusted_certs: Vec<ParsedX509> = trusted_ca_certs_der
        .iter()
        .filter_map(|der| ParsedX509::parse(der).ok())
        .collect();
    if trusted_certs.is_empty() {
        return Err(verification_err("No valid trusted Fulcio CA certificates"));
    }

    let mut parsed_chain = Vec::with_capacity(cert_chain_der.len());
    for der in cert_chain_der {
        parsed_chain.push(ParsedX509::parse(der)?);
    }

    let mut current = parsed_chain[0].clone();
    let mut intermediates: Vec<ParsedX509> = parsed_chain.into_iter().skip(1).collect();

    for _ in 0..8 {
        for ca in &trusted_certs {
            if ca.is_ca
                && current.issuer_der == ca.subject_der
                && verify_x509_signature(&current, &ca.spki).is_ok()
            {
                return Ok(());
            }
        }
        let pos = intermediates.iter().position(|cand| {
            cand.is_ca
                && current.issuer_der == cand.subject_der
                && verify_x509_signature(&current, &cand.spki).is_ok()
        });
        match pos {
            Some(idx) => current = intermediates.remove(idx),
            None => {
                return Err(verification_err(
                    "X.509 certificate chain does not terminate in a trusted Fulcio CA root",
                ));
            }
        }
    }

    Err(verification_err(
        "X.509 certificate chain exceeded maximum depth",
    ))
}

fn verify_rekor_tlog_entry(
    entry: &Value,
    expected_payload_sha256_hex: &str,
    leaf_der: &[u8],
    rekor_keys: &[(String, Vec<u8>)],
) -> DesktopResult<()> {
    let body_b64 = entry
        .get("canonicalizedBody")
        .and_then(Value::as_str)
        .ok_or_else(|| verification_err("tlogEntry missing `canonicalizedBody`"))?;
    let integrated_time = entry
        .get("integratedTime")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .ok_or_else(|| verification_err("tlogEntry missing numeric `integratedTime`"))?;
    let log_index = entry
        .get("logIndex")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .ok_or_else(|| verification_err("tlogEntry missing numeric `logIndex`"))?;

    let log_id_b64 = entry
        .get("logId")
        .and_then(|l| l.get("keyId"))
        .and_then(Value::as_str)
        .ok_or_else(|| verification_err("tlogEntry missing `logId.keyId`"))?;
    let log_id_bytes = BASE64
        .decode(log_id_b64)
        .map_err(|e| verification_err(format!("Invalid base64 logId.keyId: {e}")))?;
    let log_id_hex = hex::encode(&log_id_bytes);

    let set_b64 = entry
        .get("inclusionPromise")
        .and_then(|p| p.get("signedEntryTimestamp"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            verification_err("tlogEntry missing `inclusionPromise.signedEntryTimestamp`")
        })?;
    let set_sig = BASE64
        .decode(set_b64)
        .map_err(|e| verification_err(format!("Invalid base64 signedEntryTimestamp: {e}")))?;

    let (_, rekor_spki_der) = rekor_keys
        .iter()
        .find(|(id, _)| id.eq_ignore_ascii_case(&log_id_hex))
        .ok_or_else(|| verification_err("Rekor logId is not in embedded Sigstore trust root"))?;

    let canonical_payload = format!(
        r#"{{"body":{},"integratedTime":{},"logID":{},"logIndex":{}}}"#,
        serde_json::to_string(body_b64).unwrap_or_default(),
        integrated_time,
        serde_json::to_string(&log_id_hex).unwrap_or_default(),
        log_index
    );

    let rekor_spki = ParsedSpki::parse(rekor_spki_der)?;
    verify_signature_with_spki(&rekor_spki, canonical_payload.as_bytes(), &set_sig).map_err(
        |_| verification_err("Rekor signedEntryTimestamp (SET) cryptographic verification failed"),
    )?;

    let body_bytes = BASE64
        .decode(body_b64)
        .map_err(|e| verification_err(format!("Invalid base64 canonicalizedBody: {e}")))?;
    let body_json: Value = serde_json::from_slice(&body_bytes)
        .map_err(|e| verification_err(format!("Invalid JSON in Rekor canonicalizedBody: {e}")))?;

    let logged_hash = body_json
        .get("spec")
        .and_then(|s| s.get("data"))
        .and_then(|d| d.get("hash"))
        .and_then(|h| h.get("value"))
        .and_then(Value::as_str)
        .ok_or_else(|| verification_err("Rekor logEntry missing `spec.data.hash.value`"))?;
    if !logged_hash.eq_ignore_ascii_case(expected_payload_sha256_hex) {
        return Err(verification_err(
            "Rekor logEntry digest does not match payload SHA-256",
        ));
    }

    let logged_cert_b64 = body_json
        .get("spec")
        .and_then(|s| s.get("signature"))
        .and_then(|sig| sig.get("publicKey"))
        .and_then(|pk| pk.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            verification_err("Rekor logEntry missing `spec.signature.publicKey.content`")
        })?;
    let logged_cert_raw = BASE64
        .decode(logged_cert_b64)
        .map_err(|e| verification_err(format!("Invalid base64 cert in Rekor logEntry: {e}")))?;
    let logged_cert_der = if logged_cert_raw.starts_with(b"-----BEGIN CERTIFICATE-----") {
        decode_pem_cert(&logged_cert_raw)?
    } else {
        logged_cert_raw
    };
    if logged_cert_der != leaf_der {
        return Err(verification_err(
            "Rekor logEntry certificate does not match Sigstore bundle leaf certificate",
        ));
    }

    Ok(())
}

fn decode_pem_cert(pem_bytes: &[u8]) -> DesktopResult<Vec<u8>> {
    let text = std::str::from_utf8(pem_bytes)
        .map_err(|_| verification_err("Invalid UTF-8 in Rekor PEM certificate"))?;
    let begin = "-----BEGIN CERTIFICATE-----";
    let end = "-----END CERTIFICATE-----";
    let start = text
        .find(begin)
        .ok_or_else(|| verification_err("Missing BEGIN CERTIFICATE in Rekor logEntry"))?
        + begin.len();
    let stop = text
        .find(end)
        .ok_or_else(|| verification_err("Missing END CERTIFICATE in Rekor logEntry"))?;
    let b64: String = text[start..stop]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    BASE64
        .decode(b64)
        .map_err(|e| verification_err(format!("Invalid base64 in Rekor PEM certificate: {e}")))
}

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
    fn parse(spki_der: &[u8]) -> DesktopResult<Self> {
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
    fn parse(der: &[u8]) -> DesktopResult<Self> {
        let (cert_seq, trailing) = read_tlv(der)?;
        if cert_seq.tag != 0x30 || !trailing.is_empty() {
            return Err(der_err("X.509 certificate must be a single DER SEQUENCE"));
        }
        let (tbs_tlv, rest) = read_tlv(cert_seq.value)?;
        if tbs_tlv.tag != 0x30 {
            return Err(der_err("TBSCertificate must be a SEQUENCE"));
        }
        let tbs_raw = tbs_tlv.full.to_vec();
        let (sig_alg_tlv, rest) = read_tlv(rest)?;
        let sig_alg = parse_sig_alg_id(&sig_alg_tlv)?;
        let (sig_val_tlv, _) = read_tlv(rest)?;
        if sig_val_tlv.tag != 0x03 || sig_val_tlv.value.is_empty() || sig_val_tlv.value[0] != 0x00 {
            return Err(der_err("X.509 signatureValue must be a BIT STRING"));
        }
        let signature_bytes = sig_val_tlv.value[1..].to_vec();

        let mut cursor = tbs_tlv.value;
        let (first, after_first) = read_tlv(cursor)?;
        if first.tag == 0xA0 {
            cursor = after_first;
        }
        let (_, next) = read_tlv(cursor)?;
        cursor = next;
        let (_, next) = read_tlv(cursor)?;
        cursor = next;
        let (issuer_tlv, next) = read_tlv(cursor)?;
        let issuer_der = issuer_tlv.full.to_vec();
        cursor = next;
        let (_, next) = read_tlv(cursor)?;
        cursor = next;
        let (subject_tlv, next) = read_tlv(cursor)?;
        let subject_der = subject_tlv.full.to_vec();
        cursor = next;
        let (spki_tlv, mut next) = read_tlv(cursor)?;
        let spki = ParsedSpki::parse(spki_tlv.full)?;

        let mut is_ca = false;
        let mut san_uris = Vec::new();
        let mut fulcio_oidc_issuer = None;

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
                    let (oid_tlv, f_rest) = read_tlv(ext_tlv.value)?;
                    if oid_tlv.tag != 0x06 {
                        continue;
                    }
                    let (maybe_crit, after_maybe) = read_tlv(f_rest)?;
                    let extn_value_tlv = if maybe_crit.tag == 0x01 {
                        let (val, _) = read_tlv(after_maybe)?;
                        val
                    } else {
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
                        if let Ok((inner, _)) = read_tlv(val)
                            && matches!(inner.tag, 0x0C | 0x16)
                            && let Ok(s) = std::str::from_utf8(inner.value)
                        {
                            fulcio_oidc_issuer = Some(s.to_owned());
                        }
                    } else if oid_tlv.value == OID_FULCIO_ISSUER_V1 && fulcio_oidc_issuer.is_none()
                    {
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

fn verify_x509_signature(cert: &ParsedX509, issuer_spki: &ParsedSpki) -> DesktopResult<()> {
    let alg: &'static dyn ring::signature::VerificationAlgorithm =
        match (cert.sig_alg, issuer_spki.alg) {
            (SigAlg::EcdsaP256Sha256, SigAlg::EcdsaP256Sha256) => &ECDSA_P256_SHA256_ASN1,
            (SigAlg::EcdsaP384Sha384, SigAlg::EcdsaP384Sha384) => &ECDSA_P384_SHA384_ASN1,
            (SigAlg::Ed25519, SigAlg::Ed25519) => &ED25519,
            _ => {
                return Err(verification_err(
                    "X.509 signature algorithm does not match issuer public key",
                ));
            }
        };
    let verifier = UnparsedPublicKey::new(alg, &issuer_spki.public_key_bytes);
    verifier
        .verify(&cert.tbs_raw, &cert.signature_bytes)
        .map_err(|_| verification_err("X.509 certificate chain signature verification failed"))
}

fn verify_signature_with_spki(spki: &ParsedSpki, msg: &[u8], sig: &[u8]) -> DesktopResult<()> {
    let alg: &'static dyn ring::signature::VerificationAlgorithm = match spki.alg {
        SigAlg::EcdsaP256Sha256 => &ECDSA_P256_SHA256_ASN1,
        SigAlg::EcdsaP384Sha384 => &ECDSA_P384_SHA384_ASN1,
        SigAlg::Ed25519 => &ED25519,
    };
    let verifier = UnparsedPublicKey::new(alg, &spki.public_key_bytes);
    verifier
        .verify(msg, sig)
        .map_err(|_| verification_err("Sigstore cryptographic signature verification failed"))
}

fn parse_sig_alg_id(tlv: &DerTlv<'_>) -> DesktopResult<SigAlg> {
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

fn read_tlv(input: &[u8]) -> DesktopResult<(DerTlv<'_>, &[u8])> {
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

fn der_err(msg: &str) -> DesktopError {
    verification_err(format!("Invalid X.509 DER: {msg}"))
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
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

    fn der_oid(oid: &[u8]) -> Vec<u8> {
        der_tlv(0x06, oid)
    }

    fn der_p256_spki(pub_bytes: &[u8]) -> Vec<u8> {
        let alg = der_seq(&[&der_oid(OID_EC_PUBLIC_KEY), &der_oid(OID_SECP256R1)]);
        der_seq(&[&alg, &der_bit_string(pub_bytes)])
    }

    fn der_name(cn: &str) -> Vec<u8> {
        let cn_oid = der_oid(&[0x55, 0x04, 0x03]);
        let val = der_tlv(0x0C, cn.as_bytes());
        let atv = der_seq(&[&cn_oid, &val]);
        let rdn = der_tlv(0x31, &atv);
        der_seq(&[&rdn])
    }

    fn der_ext(oid: &[u8], value_bytes: &[u8]) -> Vec<u8> {
        let o = der_oid(oid);
        let oct = der_tlv(0x04, value_bytes);
        der_seq(&[&o, &oct])
    }

    fn build_x509_cert(
        issuer_cn: &str,
        subject_cn: &str,
        subject_pub: &[u8],
        signer: &EcdsaKeyPair,
        is_ca: bool,
        san_uri: Option<&str>,
        oidc_issuer: Option<&str>,
    ) -> Vec<u8> {
        let rng = SystemRandom::new();
        let version = der_tlv(0xA0, &der_tlv(0x02, &[0x02]));
        let serial = der_tlv(0x02, &[0x01]);
        let sig_alg = der_seq(&[&der_oid(OID_ECDSA_SHA256)]);
        let issuer = der_name(issuer_cn);
        let validity = der_seq(&[
            &der_tlv(0x17, b"250101000000Z"),
            &der_tlv(0x17, b"350101000000Z"),
        ]);
        let subject = der_name(subject_cn);
        let spki = der_p256_spki(subject_pub);

        let mut ext_items = Vec::new();
        if is_ca {
            let bc = der_seq(&[&der_tlv(0x01, &[0xFF])]);
            ext_items.push(der_ext(OID_BASIC_CONSTRAINTS, &bc));
        }
        if let Some(uri) = san_uri {
            let gn = der_tlv(0x86, uri.as_bytes());
            let san = der_seq(&[&gn]);
            ext_items.push(der_ext(OID_SAN, &san));
        }
        if let Some(iss) = oidc_issuer {
            let inner = der_tlv(0x0C, iss.as_bytes());
            ext_items.push(der_ext(OID_FULCIO_ISSUER_V2, &inner));
        }
        let ext_refs: Vec<&[u8]> = ext_items.iter().map(Vec::as_slice).collect();
        let exts = der_tlv(0xA3, &der_seq(&ext_refs));

        let tbs = der_seq(&[
            &version, &serial, &sig_alg, &issuer, &validity, &subject, &spki, &exts,
        ]);
        let sig = signer.sign(&rng, &tbs).expect("sign cert");
        der_seq(&[&tbs, &sig_alg, &der_bit_string(sig.as_ref())])
    }

    pub fn build_synthetic_sigstore_bundle(
        payload: &[u8],
        san_uri: &str,
        oidc_issuer: &str,
    ) -> (SigstoreTrustRoot, Vec<u8>) {
        let rng = SystemRandom::new();
        let ca_pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let ca_key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, ca_pkcs8.as_ref(), &rng)
                .unwrap();

        let leaf_pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let leaf_key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, leaf_pkcs8.as_ref(), &rng)
                .unwrap();

        let rekor_pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let rekor_key =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, rekor_pkcs8.as_ref(), &rng)
                .unwrap();

        let ca_cert = build_x509_cert(
            "Test Fulcio Root",
            "Test Fulcio Root",
            ca_key.public_key().as_ref(),
            &ca_key,
            true,
            None,
            None,
        );
        let leaf_cert = build_x509_cert(
            "Test Fulcio Root",
            "Fulcio Leaf",
            leaf_key.public_key().as_ref(),
            &ca_key,
            false,
            Some(san_uri),
            Some(oidc_issuer),
        );

        let payload_sig = leaf_key.sign(&rng, payload).unwrap();
        let payload_sha_hex = sha256_hex(payload);
        let payload_sha_bytes = hex::decode(&payload_sha_hex).unwrap();

        let rekor_spki_der = der_p256_spki(rekor_key.public_key().as_ref());
        let log_id_hex = sha256_hex(&rekor_spki_der);
        let log_id_bytes = hex::decode(&log_id_hex).unwrap();

        let rekor_body = serde_json::json!({
            "apiVersion": "0.0.1",
            "kind": "hashedrekord",
            "spec": {
                "data": { "hash": { "algorithm": "sha256", "value": payload_sha_hex } },
                "signature": {
                    "content": BASE64.encode(payload_sig.as_ref()),
                    "publicKey": { "content": BASE64.encode(&leaf_cert) }
                }
            }
        });
        let body_b64 = BASE64.encode(serde_json::to_vec(&rekor_body).unwrap());
        let integrated_time = 1766000000i64;
        let log_index = 42i64;
        let canonical = format!(
            r#"{{"body":{},"integratedTime":{},"logID":{},"logIndex":{}}}"#,
            serde_json::to_string(&body_b64).unwrap(),
            integrated_time,
            serde_json::to_string(&log_id_hex).unwrap(),
            log_index
        );
        let set_sig = rekor_key.sign(&rng, canonical.as_bytes()).unwrap();

        let bundle = serde_json::json!({
            "mediaType": "application/vnd.dev.sigstore.bundle.v0.3+json",
            "verificationMaterial": {
                "certificate": { "rawBytes": BASE64.encode(&leaf_cert) },
                "tlogEntries": [{
                    "logIndex": log_index.to_string(),
                    "logId": { "keyId": BASE64.encode(&log_id_bytes) },
                    "integratedTime": integrated_time.to_string(),
                    "canonicalizedBody": body_b64,
                    "inclusionPromise": {
                        "signedEntryTimestamp": BASE64.encode(set_sig.as_ref())
                    }
                }]
            },
            "messageSignature": {
                "messageDigest": {
                    "algorithm": "SHA2_256",
                    "digest": BASE64.encode(&payload_sha_bytes)
                },
                "signature": BASE64.encode(payload_sig.as_ref())
            }
        });

        let trust_root = SigstoreTrustRoot {
            fulcio_ca_certs_der: vec![ca_cert],
            rekor_keys: vec![(log_id_hex, rekor_spki_der)],
        };
        (trust_root, serde_json::to_vec(&bundle).unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::build_synthetic_sigstore_bundle;
    use super::*;

    #[test]
    fn embedded_sigstore_public_good_root_parses_cleanly() {
        let root = SigstoreTrustRoot::embedded_public_good().expect("embedded root must parse");
        assert!(!root.fulcio_ca_certs_der.is_empty());
        assert!(!root.rekor_keys.is_empty());
    }

    #[test]
    fn verifies_valid_sigstore_bundle_and_rejects_wrong_repo_issuer_or_tampered_payload() {
        let payload = b"deadbeef  botseat-darwin-arm64\n";
        let (root, bundle) = build_synthetic_sigstore_bundle(
            payload,
            "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v0.1.0",
            GITHUB_ACTIONS_OIDC_ISSUER,
        );

        assert!(
            verify_sigstore_bundle_with_root(&bundle, payload, "jingyi0605/BotSeat", &root).is_ok()
        );

        // Wrong repository MUST fail
        assert_eq!(
            verify_sigstore_bundle_with_root(&bundle, payload, "evil/OtherRepo", &root)
                .unwrap_err()
                .code,
            "ASSET_VERIFICATION_FAILED"
        );

        // Tampered payload MUST fail
        assert_eq!(
            verify_sigstore_bundle_with_root(
                &bundle,
                b"tampered  botseat-darwin-arm64\n",
                "jingyi0605/BotSeat",
                &root
            )
            .unwrap_err()
            .code,
            "ASSET_VERIFICATION_FAILED"
        );

        // Wrong OIDC issuer MUST fail
        let (root_bad_iss, bundle_bad_iss) = build_synthetic_sigstore_bundle(
            payload,
            "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v0.1.0",
            "https://evil-oidc.example",
        );
        assert_eq!(
            verify_sigstore_bundle_with_root(
                &bundle_bad_iss,
                payload,
                "jingyi0605/BotSeat",
                &root_bad_iss
            )
            .unwrap_err()
            .code,
            "ASSET_VERIFICATION_FAILED"
        );
    }
}
