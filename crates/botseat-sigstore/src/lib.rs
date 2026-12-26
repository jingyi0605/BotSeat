//! Shared strict Sigstore bundle (`.sigstore.json`) verification crate for `botseat-cli`
//! and `botseat-desktop` (zero network/DB/async dependencies).
//!
//! Security invariants:
//! 1. NEVER accepts untrusted bundle-supplied `publicKey.rawBytes`.
//! 2. Embeds the official Sigstore Public Good Instance `sigstore_trusted_root.json`
//!    and enforces `validFor.{start,end}` on both Fulcio CAs and Rekor public keys.
//! 3. Strictly parses RFC 5280 X.509 DER certificates:
//!    - Rejects trailing DER bytes and mismatched `TBSCertificate.signature` vs outer `signatureAlgorithm`
//!    - Parses `Validity` (`UTCTime` `0x17` and `GeneralizedTime` `0x18`) and enforces that
//!      Rekor `integratedTime` lies within `[notBefore, notAfter]` of the leaf and verified chain
//!    - Enforces `BasicConstraints` (`cA`, `pathLenConstraint`) and `ExtendedKeyUsage` (`codeSigning`)
//!    - Enforces exact GitHub Actions workflow + tag SAN URI identity (preventing cross-version replay)
//!      and Fulcio OIDC Issuer (`https://token.actions.githubusercontent.com`)
//! 4. Verifies Rekor `tlogEntries`:
//!    - Enforces `integratedTime` inside matched Rekor key `validFor`
//!    - Verifies RFC 8785 (JCS) `inclusionPromise.signedEntryTimestamp` (SET) signature
//!    - Verifies `kind == "hashedrekord"`, `spec.data.hash.algorithm == "sha256"`,
//!      `spec.data.hash.value == sha256(payload)`, `spec.signature.content == messageSignature.signature`,
//!      and `spec.signature.publicKey.content == leaf_der`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::{DateTime, NaiveDate, Utc};
use ring::signature::{ECDSA_P256_SHA256_ASN1, ECDSA_P384_SHA384_ASN1, ED25519, UnparsedPublicKey};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Official Sigstore Public Good Instance trust root embedded at compile time
/// (single source of truth shared between `botseat-cli` and `botseat-desktop`).
const EMBEDDED_SIGSTORE_TRUSTED_ROOT_JSON: &str =
    include_str!("../../botseat-cli/assets/sigstore_trusted_root.json");

/// GitHub Actions OIDC issuer expected in Fulcio leaf certificates.
pub const GITHUB_ACTIONS_OIDC_ISSUER: &str = "https://token.actions.githubusercontent.com";

/// Official release workflow filename in `.github/workflows/cli-release.yml` (Spec 003.1).
pub const CLI_RELEASE_WORKFLOW_FILENAME: &str = "cli-release.yml";

// DER-encoded OID value bytes (without tag 0x06 and length).
const OID_ECDSA_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02]; // 1.2.840.10045.4.3.2
const OID_ECDSA_SHA384: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x03]; // 1.2.840.10045.4.3.3
const OID_ED25519: &[u8] = &[0x2B, 0x65, 0x70]; // 1.3.101.112
const OID_EC_PUBLIC_KEY: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01]; // 1.2.840.10045.2.1
const OID_SECP256R1: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07]; // 1.2.840.10045.3.1.7
const OID_SECP384R1: &[u8] = &[0x2B, 0x81, 0x04, 0x00, 0x22]; // 1.3.132.0.34
const OID_SAN: &[u8] = &[0x55, 0x1D, 0x11]; // 2.5.29.17
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1D, 0x13]; // 2.5.29.19
const OID_EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1D, 0x25]; // 2.5.29.37
const OID_EKU_CODE_SIGNING: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03]; // 1.3.6.1.5.5.7.3.3
// 1.3.6.1.4.1.57264.1.1 (Fulcio OIDC Issuer v1)
const OID_FULCIO_ISSUER_V1: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x83, 0xBF, 0x30, 0x01, 0x01];
// 1.3.6.1.4.1.57264.1.8 (Fulcio OIDC Issuer v2)
const OID_FULCIO_ISSUER_V2: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x83, 0xBF, 0x30, 0x01, 0x08];

/// Error returned when Sigstore bundle verification fails.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SigstoreError(pub String);

pub type SigstoreResult<T> = Result<T, SigstoreError>;

fn err(msg: impl Into<String>) -> SigstoreError {
    SigstoreError(msg.into())
}

/// Compute lowercase hex SHA-256 of bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

/// Optional inclusive `[start, end]` validity window parsed from Sigstore `trusted_root.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValidForWindow {
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
}

impl ValidForWindow {
    pub fn contains_unix_secs(&self, ts_secs: i64) -> bool {
        let Some(dt) = DateTime::<Utc>::from_timestamp(ts_secs, 0) else {
            return false;
        };
        self.start.is_none_or(|s| dt >= s) && self.end.is_none_or(|e| dt <= e)
    }

    fn parse(val: Option<&Value>, label: &str) -> SigstoreResult<Self> {
        let Some(obj) = val else {
            return Ok(Self::default());
        };
        let start = match obj.get("start").and_then(Value::as_str) {
            Some(s) if !s.trim().is_empty() => Some(
                DateTime::parse_from_rfc3339(s.trim())
                    .map_err(|e| err(format!("Invalid RFC3339 {label}.validFor.start `{s}`: {e}")))?
                    .with_timezone(&Utc),
            ),
            _ => None,
        };
        let end = match obj.get("end").and_then(Value::as_str) {
            Some(s) if !s.trim().is_empty() => Some(
                DateTime::parse_from_rfc3339(s.trim())
                    .map_err(|e| err(format!("Invalid RFC3339 {label}.validFor.end `{s}`: {e}")))?
                    .with_timezone(&Utc),
            ),
            _ => None,
        };
        if let (Some(s), Some(e)) = (start, end)
            && s > e
        {
            return Err(err(format!(
                "Invalid {label}.validFor window: start is after end"
            )));
        }
        Ok(Self { start, end })
    }
}

/// Expected Fulcio certificate identity (exact SAN URI match, preventing cross-version replay).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigstoreIdentity {
    pub expected_san_uri: String,
    pub expected_oidc_issuer: String,
}

impl SigstoreIdentity {
    /// Builds the exact GitHub Actions SAN URI for `.github/workflows/cli-release.yml@refs/tags/<tag>`.
    /// Automatically prefixes a leading `v` to `version` if omitted (matching `.github/workflows/cli-release.yml`).
    pub fn cli_release(repository: &str, version: &str) -> SigstoreResult<Self> {
        let repo = repository.trim().trim_matches('/');
        let ver = version.trim();
        if repo.is_empty() || !repo.contains('/') || repo.contains(char::is_whitespace) {
            return Err(err(format!("Invalid repository identifier `{repository}`")));
        }
        if ver.is_empty()
            || ver.contains("..")
            || !ver
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(err(format!("Invalid release version `{version}`")));
        }
        let tag = if ver.starts_with('v') {
            ver.to_string()
        } else {
            format!("v{ver}")
        };
        Ok(Self {
            expected_san_uri: format!(
                "https://github.com/{repo}/.github/workflows/{CLI_RELEASE_WORKFLOW_FILENAME}@refs/tags/{tag}"
            ),
            expected_oidc_issuer: GITHUB_ACTIONS_OIDC_ISSUER.to_string(),
        })
    }

    /// Builds an identity with an explicit exact SAN URI and GitHub Actions OIDC issuer.
    pub fn exact_san_uri(uri: impl Into<String>) -> Self {
        Self {
            expected_san_uri: uri.into(),
            expected_oidc_issuer: GITHUB_ACTIONS_OIDC_ISSUER.to_string(),
        }
    }
}

/// One Fulcio certificate authority entry from `trusted_root.json`, including its `validFor` window.
#[derive(Debug, Clone)]
pub struct TrustedFulcioCa {
    /// Chain certificates in DER form (e.g. `[intermediate, root]` or `[root]`).
    pub certs_der: Vec<Vec<u8>>,
    pub valid_for: ValidForWindow,
}

/// One Rekor transparency log public key entry from `trusted_root.json`, including its `validFor` window.
#[derive(Debug, Clone)]
pub struct TrustedRekorKey {
    pub log_id_hex: String,
    pub spki_der: Vec<u8>,
    pub valid_for: ValidForWindow,
}

/// Trusted Fulcio CA entries and Rekor transparency log public keys.
#[derive(Debug, Clone)]
pub struct SigstoreTrustRoot {
    pub fulcio_cas: Vec<TrustedFulcioCa>,
    pub rekor_keys: Vec<TrustedRekorKey>,
}

impl SigstoreTrustRoot {
    /// Parse the embedded official Sigstore Public Good `trusted_root.json`.
    pub fn embedded_public_good() -> SigstoreResult<Self> {
        Self::from_trusted_root_json(EMBEDDED_SIGSTORE_TRUSTED_ROOT_JSON)
    }

    /// Parse a Sigstore `trusted_root.json` document including all `validFor` windows.
    pub fn from_trusted_root_json(json_str: &str) -> SigstoreResult<Self> {
        let root: Value = serde_json::from_str(json_str)
            .map_err(|e| err(format!("Failed to parse Sigstore trust root JSON: {e}")))?;

        let mut fulcio_cas = Vec::new();
        if let Some(cas) = root.get("certificateAuthorities").and_then(Value::as_array) {
            for ca in cas {
                let valid_for = ValidForWindow::parse(ca.get("validFor"), "certificateAuthority")?;
                let mut certs_der = Vec::new();
                if let Some(certs) = ca
                    .get("certChain")
                    .and_then(|c| c.get("certificates"))
                    .and_then(Value::as_array)
                {
                    for c in certs {
                        if let Some(b64) = c.get("rawBytes").and_then(Value::as_str)
                            && let Ok(der) = BASE64.decode(b64)
                        {
                            certs_der.push(der);
                        }
                    }
                }
                if !certs_der.is_empty() {
                    fulcio_cas.push(TrustedFulcioCa {
                        certs_der,
                        valid_for,
                    });
                }
            }
        }

        let mut rekor_keys = Vec::new();
        if let Some(tlogs) = root.get("tlogs").and_then(Value::as_array) {
            for tl in tlogs {
                let pk_obj = tl.get("publicKey");
                let valid_for = ValidForWindow::parse(
                    pk_obj.and_then(|p| p.get("validFor")),
                    "tlog.publicKey",
                )?;
                if let Some(pk_b64) = pk_obj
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
                    rekor_keys.push(TrustedRekorKey {
                        log_id_hex,
                        spki_der,
                        valid_for,
                    });
                }
            }
        }

        if fulcio_cas.is_empty() || rekor_keys.is_empty() {
            return Err(err(
                "Sigstore trust root contains no Fulcio CAs or Rekor keys",
            ));
        }

        Ok(Self {
            fulcio_cas,
            rekor_keys,
        })
    }
}

/// Verify a Sigstore bundle JSON (`.sigstore.json`) against `payload` and `identity`
/// using the embedded Sigstore Public Good trust root.
pub fn verify_sigstore_bundle(
    bundle_bytes: &[u8],
    payload: &[u8],
    identity: &SigstoreIdentity,
) -> SigstoreResult<()> {
    let trust_root = SigstoreTrustRoot::embedded_public_good()?;
    verify_sigstore_bundle_with_root(bundle_bytes, payload, identity, &trust_root)
}

/// Verify a Sigstore bundle JSON against an explicit `SigstoreTrustRoot` and `SigstoreIdentity`.
/// NEVER accepts untrusted bundle-supplied `publicKey.rawBytes`!
pub fn verify_sigstore_bundle_with_root(
    bundle_bytes: &[u8],
    payload: &[u8],
    identity: &SigstoreIdentity,
    trust_root: &SigstoreTrustRoot,
) -> SigstoreResult<()> {
    let bundle: Value = serde_json::from_slice(bundle_bytes)
        .map_err(|e| err(format!("Invalid Sigstore bundle JSON: {e}")))?;

    let msg_sig = bundle
        .get("messageSignature")
        .ok_or_else(|| err("Sigstore bundle missing `messageSignature`"))?;

    let payload_sha256_bytes = {
        let mut h = Sha256::new();
        h.update(payload);
        h.finalize().to_vec()
    };
    let payload_sha256_hex = hex::encode(&payload_sha256_bytes);

    // 1. Check optional messageDigest algorithm ("SHA2_256") and digest match payload SHA-256.
    if let Some(md) = msg_sig.get("messageDigest") {
        let alg = md
            .get("algorithm")
            .and_then(Value::as_str)
            .ok_or_else(|| err("Sigstore bundle `messageDigest` missing `algorithm`"))?;
        if alg != "SHA2_256" {
            return Err(err(format!(
                "Unsupported Sigstore messageDigest algorithm `{alg}` (expected `SHA2_256`)"
            )));
        }
        let digest_b64 = md
            .get("digest")
            .and_then(Value::as_str)
            .ok_or_else(|| err("Sigstore bundle `messageDigest` missing `digest`"))?;
        let expected_digest = BASE64.decode(digest_b64).map_err(|e| {
            err(format!(
                "Invalid base64 messageDigest in Sigstore bundle: {e}"
            ))
        })?;
        if expected_digest != payload_sha256_bytes {
            return Err(err(
                "Sigstore bundle messageDigest does not match downloaded payload",
            ));
        }
    }

    let sig_b64 = msg_sig
        .get("signature")
        .and_then(Value::as_str)
        .ok_or_else(|| err("Sigstore bundle missing `messageSignature.signature`"))?;
    let signature = BASE64
        .decode(sig_b64)
        .map_err(|e| err(format!("Invalid base64 signature in bundle: {e}")))?;

    let vm = bundle
        .get("verificationMaterial")
        .ok_or_else(|| err("Sigstore bundle missing `verificationMaterial`"))?;

    // 2. Extract X.509 certificate chain (strictly rejecting bare untrusted publicKey).
    let cert_chain_der = extract_bundle_cert_chain(vm)?;
    let leaf_der = &cert_chain_der[0];
    let leaf_cert = ParsedX509::parse(leaf_der)?;

    if leaf_cert.is_ca {
        return Err(err(
            "Fulcio leaf certificate must not have BasicConstraints cA=true",
        ));
    }
    if !leaf_cert.has_code_signing_eku {
        return Err(err(
            "Fulcio leaf certificate missing ExtendedKeyUsage codeSigning (1.3.6.1.5.5.7.3.3)",
        ));
    }

    // 3. Strictly verify exact leaf SAN URI identity (workflow + tag) and Fulcio OIDC issuer.
    if !leaf_cert
        .san_uris
        .iter()
        .any(|uri| uri == &identity.expected_san_uri)
    {
        return Err(err(format!(
            "Fulcio leaf certificate SAN URI does not match expected `{}` (found {:?})",
            identity.expected_san_uri, leaf_cert.san_uris
        )));
    }

    if leaf_cert.fulcio_oidc_issuer.as_deref() != Some(identity.expected_oidc_issuer.as_str()) {
        return Err(err(format!(
            "Fulcio leaf certificate OIDC issuer does not match `{}` (found {:?})",
            identity.expected_oidc_issuer, leaf_cert.fulcio_oidc_issuer
        )));
    }

    // 4. Verify message signature over `payload` using leaf certificate's public key.
    verify_signature_with_spki(&leaf_cert.spki, payload, &signature)?;

    // 5. Cryptographically verify Rekor transparency log entry (SET, hashedrekord fields,
    //    Rekor key validFor window) AND verify X.509 certificate chain + validity windows
    //    + Fulcio CA validFor window at the verified Rekor `integratedTime`.
    let tlog_entries = vm
        .get("tlogEntries")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| err("Sigstore bundle missing transparency log entry (`tlogEntries`)"))?;

    let mut verified_tlog = false;
    let mut last_err = String::new();
    for entry in tlog_entries {
        match verify_rekor_tlog_entry(
            entry,
            &payload_sha256_hex,
            &signature,
            leaf_der,
            &trust_root.rekor_keys,
        )
        .and_then(|integrated_time| {
            verify_cert_chain_against_trust_root(
                &cert_chain_der,
                &trust_root.fulcio_cas,
                integrated_time,
            )
        }) {
            Ok(()) => {
                verified_tlog = true;
                break;
            }
            Err(e) => {
                last_err = e.0;
            }
        }
    }
    if !verified_tlog {
        return Err(err(format!(
            "Rekor / certificate chain verification failed: {last_err}"
        )));
    }

    Ok(())
}

fn extract_bundle_cert_chain(vm: &Value) -> SigstoreResult<Vec<Vec<u8>>> {
    let mut chain = Vec::new();
    if let Some(certs) = vm
        .get("x509CertificateChain")
        .and_then(|c| c.get("certificates"))
        .and_then(Value::as_array)
    {
        for c in certs {
            if let Some(b64) = c.get("rawBytes").and_then(Value::as_str) {
                let der = BASE64.decode(b64).map_err(|e| {
                    err(format!(
                        "Invalid base64 certificate in x509CertificateChain: {e}"
                    ))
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
            .map_err(|e| err(format!("Invalid base64 leaf certificate in bundle: {e}")))?;
        chain.push(der);
    }

    if chain.is_empty() {
        return Err(err(
            "Sigstore bundle missing Fulcio X.509 certificate chain (`certificate` / `x509CertificateChain`); untrusted bare public keys are strictly forbidden.",
        ));
    }
    Ok(chain)
}

/// Verify that `cert_chain_der[0]` chains cryptographically to one of `trusted_cas`,
/// enforcing X.509 `[notBefore, notAfter]` on every cert in the chain, `BasicConstraints`
/// `cA` & `pathLenConstraint`, `ExtendedKeyUsage` `codeSigning`, and matched Fulcio CA `validFor`
/// at `integrated_time`.
fn verify_cert_chain_against_trust_root(
    cert_chain_der: &[Vec<u8>],
    trusted_cas: &[TrustedFulcioCa],
    integrated_time: i64,
) -> SigstoreResult<()> {
    let integrated_dt = DateTime::<Utc>::from_timestamp(integrated_time, 0)
        .ok_or_else(|| err("Invalid Rekor integratedTime timestamp"))?;

    let mut parsed_cas: Vec<(Vec<ParsedX509>, &ValidForWindow)> = Vec::new();
    for ca in trusted_cas {
        let mut parsed_certs = Vec::with_capacity(ca.certs_der.len());
        let mut all_ok = true;
        for der in &ca.certs_der {
            match ParsedX509::parse(der) {
                Ok(cert) => parsed_certs.push(cert),
                Err(_) => {
                    all_ok = false;
                    break;
                }
            }
        }
        if all_ok && !parsed_certs.is_empty() {
            parsed_cas.push((parsed_certs, &ca.valid_for));
        }
    }
    if parsed_cas.is_empty() {
        return Err(err("No valid trusted Fulcio CA certificates available"));
    }

    let mut parsed_chain = Vec::with_capacity(cert_chain_der.len());
    for der in cert_chain_der {
        parsed_chain.push(ParsedX509::parse(der)?);
    }

    let mut current = parsed_chain[0].clone();
    if !current.is_valid_at(integrated_dt) {
        return Err(err(format!(
            "Leaf certificate validity window [{}, {}] does not contain Rekor integratedTime {}",
            current.not_before, current.not_after, integrated_dt
        )));
    }

    let mut remaining_intermediates: Vec<ParsedX509> = parsed_chain.into_iter().skip(1).collect();
    // RFC 5280 §6.1.4(l)-(m): number of non-self-issued CA certificates already traversed below the next issuer.
    let mut intermediates_below: u32 = 0;

    for _depth in 0..8 {
        // 1. Check if `current` is directly signed by any trusted CA cert whose CA entry is valid at `integrated_time`.
        let mut matched_retired_ca = false;
        let mut matched_expired_ca = false;
        let mut matched_pathlen_violation = false;

        for (ca_certs, valid_for) in &parsed_cas {
            for (idx, ca_cert) in ca_certs.iter().enumerate() {
                if !ca_cert.is_ca
                    || current.issuer_der != ca_cert.subject_der
                    || verify_x509_signature(&current, &ca_cert.spki).is_err()
                {
                    continue;
                }
                if ca_cert.has_eku_extension && !ca_cert.has_code_signing_eku {
                    continue;
                }
                if let Some(max_len) = ca_cert.path_len_constraint
                    && intermediates_below > max_len
                {
                    matched_pathlen_violation = true;
                    continue;
                }
                if !valid_for.contains_unix_secs(integrated_time) {
                    matched_retired_ca = true;
                    continue;
                }
                if !ca_cert.is_valid_at(integrated_dt) {
                    matched_expired_ca = true;
                    continue;
                }
                // If this trusted CA entry has ancestor certs above `ca_cert` (e.g. [intermediate, root]),
                // verify validity & pathLen along the rest of the trusted CA chain as well.
                if verify_trusted_ca_ancestors(ca_certs, idx, intermediates_below, integrated_dt)
                    .is_ok()
                {
                    return Ok(());
                }
                matched_expired_ca = true;
            }
        }

        // 2. Otherwise find the signing intermediate in the bundle chain.
        let mut found_idx = None;
        for (i, cand) in remaining_intermediates.iter().enumerate() {
            if !cand.is_ca
                || current.issuer_der != cand.subject_der
                || verify_x509_signature(&current, &cand.spki).is_err()
            {
                continue;
            }
            if cand.has_eku_extension && !cand.has_code_signing_eku {
                return Err(err(
                    "Intermediate CA certificate EKU extension does not permit codeSigning",
                ));
            }
            if let Some(max_len) = cand.path_len_constraint
                && intermediates_below > max_len
            {
                return Err(err(format!(
                    "Intermediate CA pathLenConstraint ({max_len}) exceeded by chain depth ({intermediates_below})"
                )));
            }
            if !cand.is_valid_at(integrated_dt) {
                return Err(err(format!(
                    "Intermediate certificate validity window [{}, {}] does not contain Rekor integratedTime {}",
                    cand.not_before, cand.not_after, integrated_dt
                )));
            }
            found_idx = Some(i);
            break;
        }

        match found_idx {
            Some(idx) => {
                let next_cert = remaining_intermediates.remove(idx);
                if next_cert.subject_der != next_cert.issuer_der {
                    intermediates_below = intermediates_below.saturating_add(1);
                }
                current = next_cert;
            }
            None => {
                if matched_pathlen_violation {
                    return Err(err(
                        "Trusted Fulcio CA pathLenConstraint exceeded by certificate chain",
                    ));
                }
                if matched_retired_ca {
                    return Err(err(format!(
                        "Matched Fulcio CA is outside its trusted-root validFor window at Rekor integratedTime {integrated_dt}"
                    )));
                }
                if matched_expired_ca {
                    return Err(err(format!(
                        "Matched Fulcio CA certificate is outside its X.509 validity window at Rekor integratedTime {integrated_dt}"
                    )));
                }
                return Err(err(
                    "X.509 certificate chain does not terminate in a trusted Fulcio CA root",
                ));
            }
        }
    }

    Err(err(
        "X.509 certificate chain exceeded maximum depth without reaching trusted Fulcio CA",
    ))
}

fn verify_trusted_ca_ancestors(
    ca_certs: &[ParsedX509],
    start_idx: usize,
    mut intermediates_below: u32,
    integrated_dt: DateTime<Utc>,
) -> SigstoreResult<()> {
    let mut cur = &ca_certs[start_idx];
    for ancestor in ca_certs.iter().skip(start_idx + 1) {
        if cur.subject_der != cur.issuer_der {
            intermediates_below = intermediates_below.saturating_add(1);
        }
        if !ancestor.is_ca
            || cur.issuer_der != ancestor.subject_der
            || verify_x509_signature(cur, &ancestor.spki).is_err()
        {
            return Err(err("Trusted CA entry ancestor chain signature mismatch"));
        }
        if ancestor.has_eku_extension && !ancestor.has_code_signing_eku {
            return Err(err("Trusted CA ancestor EKU does not permit codeSigning"));
        }
        if let Some(max_len) = ancestor.path_len_constraint
            && intermediates_below > max_len
        {
            return Err(err("Trusted CA ancestor pathLenConstraint exceeded"));
        }
        if !ancestor.is_valid_at(integrated_dt) {
            return Err(err("Trusted CA ancestor outside X.509 validity window"));
        }
        cur = ancestor;
    }
    Ok(())
}

/// Verify a single Rekor transparency log entry and return its verified `integratedTime`.
fn verify_rekor_tlog_entry(
    entry: &Value,
    expected_payload_sha256_hex: &str,
    expected_signature: &[u8],
    leaf_der: &[u8],
    rekor_keys: &[TrustedRekorKey],
) -> SigstoreResult<i64> {
    let body_b64 = entry
        .get("canonicalizedBody")
        .and_then(Value::as_str)
        .ok_or_else(|| err("tlogEntry missing `canonicalizedBody`"))?;
    let integrated_time = entry
        .get("integratedTime")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .ok_or_else(|| err("tlogEntry missing numeric `integratedTime`"))?;
    let log_index = entry
        .get("logIndex")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .ok_or_else(|| err("tlogEntry missing numeric `logIndex`"))?;

    let log_id_b64 = entry
        .get("logId")
        .and_then(|l| l.get("keyId"))
        .and_then(Value::as_str)
        .ok_or_else(|| err("tlogEntry missing `logId.keyId`"))?;
    let log_id_bytes = BASE64
        .decode(log_id_b64)
        .map_err(|e| err(format!("Invalid base64 logId.keyId: {e}")))?;
    let log_id_hex = hex::encode(&log_id_bytes);

    let set_b64 = entry
        .get("inclusionPromise")
        .and_then(|p| p.get("signedEntryTimestamp"))
        .and_then(Value::as_str)
        .ok_or_else(|| err("tlogEntry missing `inclusionPromise.signedEntryTimestamp`"))?;
    let set_sig = BASE64
        .decode(set_b64)
        .map_err(|e| err(format!("Invalid base64 signedEntryTimestamp: {e}")))?;

    let rekor_key = rekor_keys
        .iter()
        .find(|k| k.log_id_hex.eq_ignore_ascii_case(&log_id_hex))
        .ok_or_else(|| {
            err(format!(
                "Rekor logId `{log_id_hex}` is not in the embedded Sigstore trust root"
            ))
        })?;

    if !rekor_key.valid_for.contains_unix_secs(integrated_time) {
        return Err(err(format!(
            "Rekor integratedTime {integrated_time} is outside Rekor key validFor window"
        )));
    }

    // RFC 8785 (JCS) canonical JSON payload signed by Rekor SET:
    // Keys sorted alphabetically: `body`, `integratedTime`, `logID`, `logIndex`.
    let canonical_payload = format!(
        r#"{{"body":{},"integratedTime":{},"logID":{},"logIndex":{}}}"#,
        serde_json::to_string(body_b64).unwrap_or_default(),
        integrated_time,
        serde_json::to_string(&log_id_hex).unwrap_or_default(),
        log_index
    );

    let rekor_spki = ParsedSpki::parse(&rekor_key.spki_der)?;
    verify_signature_with_spki(&rekor_spki, canonical_payload.as_bytes(), &set_sig).map_err(
        |_| {
            err(
                "Rekor inclusionPromise signedEntryTimestamp (SET) cryptographic verification failed",
            )
        },
    )?;

    let body_bytes = BASE64
        .decode(body_b64)
        .map_err(|e| err(format!("Invalid base64 canonicalizedBody: {e}")))?;
    let body_json: Value = serde_json::from_slice(&body_bytes)
        .map_err(|e| err(format!("Invalid JSON in Rekor canonicalizedBody: {e}")))?;

    let kind = body_json
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| err("Rekor logEntry missing `kind`"))?;
    if kind != "hashedrekord" {
        return Err(err(format!(
            "Unsupported Rekor logEntry kind `{kind}` (expected `hashedrekord`)"
        )));
    }

    let hash_alg = body_json
        .get("spec")
        .and_then(|s| s.get("data"))
        .and_then(|d| d.get("hash"))
        .and_then(|h| h.get("algorithm"))
        .and_then(Value::as_str)
        .ok_or_else(|| err("Rekor logEntry missing `spec.data.hash.algorithm`"))?;
    if !hash_alg.eq_ignore_ascii_case("sha256") {
        return Err(err(format!(
            "Unsupported Rekor logEntry hash algorithm `{hash_alg}` (expected `sha256`)"
        )));
    }

    let logged_hash = body_json
        .get("spec")
        .and_then(|s| s.get("data"))
        .and_then(|d| d.get("hash"))
        .and_then(|h| h.get("value"))
        .and_then(Value::as_str)
        .ok_or_else(|| err("Rekor logEntry missing `spec.data.hash.value`"))?;
    if !logged_hash.eq_ignore_ascii_case(expected_payload_sha256_hex) {
        return Err(err(format!(
            "Rekor logEntry digest `{logged_hash}` does not match payload SHA-256 `{expected_payload_sha256_hex}`"
        )));
    }

    let logged_sig_b64 = body_json
        .get("spec")
        .and_then(|s| s.get("signature"))
        .and_then(|sig| sig.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| err("Rekor logEntry missing `spec.signature.content`"))?;
    let logged_sig = BASE64
        .decode(logged_sig_b64)
        .map_err(|e| err(format!("Invalid base64 signature in Rekor logEntry: {e}")))?;
    if logged_sig != expected_signature {
        return Err(err(
            "Rekor logEntry `spec.signature.content` does not match bundle `messageSignature.signature`",
        ));
    }

    let logged_cert_b64 = body_json
        .get("spec")
        .and_then(|s| s.get("signature"))
        .and_then(|sig| sig.get("publicKey"))
        .and_then(|pk| pk.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| err("Rekor logEntry missing `spec.signature.publicKey.content`"))?;
    let logged_cert_raw = BASE64
        .decode(logged_cert_b64)
        .map_err(|e| err(format!("Invalid base64 certificate in Rekor logEntry: {e}")))?;
    let logged_cert_der = if logged_cert_raw.starts_with(b"-----BEGIN CERTIFICATE-----")
        || logged_cert_raw
            .windows(b"-----END CERTIFICATE-----".len())
            .any(|w| w == b"-----END CERTIFICATE-----")
    {
        decode_pem_cert(&logged_cert_raw)?
    } else {
        logged_cert_raw
    };
    if logged_cert_der != leaf_der {
        return Err(err(
            "Rekor logEntry certificate does not match Sigstore bundle leaf certificate",
        ));
    }

    Ok(integrated_time)
}

fn decode_pem_cert(pem_bytes: &[u8]) -> SigstoreResult<Vec<u8>> {
    let text = std::str::from_utf8(pem_bytes)
        .map_err(|_| err("Invalid UTF-8 in Rekor PEM certificate"))?;
    let begin = "-----BEGIN CERTIFICATE-----";
    let end = "-----END CERTIFICATE-----";
    let begin_pos = text
        .find(begin)
        .ok_or_else(|| err("Missing BEGIN CERTIFICATE in Rekor logEntry"))?;
    let start = begin_pos + begin.len();
    let rest = &text[start..];
    let rel_stop = rest
        .find(end)
        .ok_or_else(|| err("Missing END CERTIFICATE after BEGIN CERTIFICATE in Rekor logEntry"))?;
    let b64: String = rest[..rel_stop]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if b64.is_empty() {
        return Err(err("Empty base64 body in Rekor PEM certificate"));
    }
    BASE64
        .decode(b64)
        .map_err(|e| err(format!("Invalid base64 in Rekor PEM certificate: {e}")))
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
    fn parse(spki_der: &[u8]) -> SigstoreResult<Self> {
        let (tlv, trailing) = read_tlv(spki_der)?;
        if tlv.tag != 0x30 || !trailing.is_empty() {
            return Err(der_err("SPKI must be a single DER SEQUENCE"));
        }
        let (alg_tlv, rest) = read_tlv(tlv.value)?;
        if alg_tlv.tag != 0x30 {
            return Err(der_err("SPKI algorithm must be a SEQUENCE"));
        }
        let (oid_tlv, alg_params) = read_tlv(alg_tlv.value)?;
        if oid_tlv.tag != 0x06 {
            return Err(der_err("SPKI algorithm missing OID"));
        }
        let (pk_tlv, pk_trailing) = read_tlv(rest)?;
        if !pk_trailing.is_empty() {
            return Err(der_err("Trailing bytes in SPKI after subjectPublicKey"));
        }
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
    not_before: DateTime<Utc>,
    not_after: DateTime<Utc>,
    subject_der: Vec<u8>,
    spki: ParsedSpki,
    is_ca: bool,
    path_len_constraint: Option<u32>,
    has_eku_extension: bool,
    has_code_signing_eku: bool,
    san_uris: Vec<String>,
    fulcio_oidc_issuer: Option<String>,
}

impl ParsedX509 {
    fn is_valid_at(&self, dt: DateTime<Utc>) -> bool {
        dt >= self.not_before && dt <= self.not_after
    }

    fn parse(der: &[u8]) -> SigstoreResult<Self> {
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

        // 3. signatureValue (BIT STRING) — reject any trailing bytes!
        let (sig_val_tlv, cert_trailing) = read_tlv(rest)?;
        if !cert_trailing.is_empty() {
            return Err(der_err("Trailing bytes after X.509 signatureValue"));
        }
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
        let (serial_tlv, next) = read_tlv(cursor)?;
        if serial_tlv.tag != 0x02 {
            return Err(der_err("TBSCertificate serialNumber must be an INTEGER"));
        }
        cursor = next;
        // signature AlgorithmIdentifier — MUST match outer signatureAlgorithm!
        let (tbs_sig_alg_tlv, next) = read_tlv(cursor)?;
        let tbs_sig_alg = parse_sig_alg_id(&tbs_sig_alg_tlv)?;
        if tbs_sig_alg != sig_alg || tbs_sig_alg_tlv.full != sig_alg_tlv.full {
            return Err(der_err(
                "TBSCertificate signature algorithm does not match outer signatureAlgorithm",
            ));
        }
        cursor = next;
        // issuer Name
        let (issuer_tlv, next) = read_tlv(cursor)?;
        let issuer_der = issuer_tlv.full.to_vec();
        cursor = next;
        // validity SEQUENCE { notBefore Time, notAfter Time }
        let (validity_tlv, next) = read_tlv(cursor)?;
        let (not_before, not_after) = parse_x509_validity(&validity_tlv)?;
        cursor = next;
        // subject Name
        let (subject_tlv, next) = read_tlv(cursor)?;
        let subject_der = subject_tlv.full.to_vec();
        cursor = next;
        // subjectPublicKeyInfo
        let (spki_tlv, mut next) = read_tlv(cursor)?;
        let spki = ParsedSpki::parse(spki_tlv.full)?;

        let mut is_ca = false;
        let mut path_len_constraint = None;
        let mut has_eku_extension = false;
        let mut has_code_signing_eku = false;
        let mut san_uris = Vec::new();
        let mut fulcio_oidc_issuer = None;

        // Optional fields: [1] issuerUniqueID, [2] subjectUniqueID, [3] extensions
        while !next.is_empty() {
            let (opt_tlv, rest_opt) = read_tlv(next)?;
            next = rest_opt;
            if opt_tlv.tag == 0xA3 {
                let (exts_seq, ext_outer_trailing) = read_tlv(opt_tlv.value)?;
                if exts_seq.tag != 0x30 || !ext_outer_trailing.is_empty() {
                    return Err(der_err("X.509 extensions must be a single SEQUENCE"));
                }
                let mut ext_cursor = exts_seq.value;
                while !ext_cursor.is_empty() {
                    let (ext_tlv, ext_rest) = read_tlv(ext_cursor)?;
                    ext_cursor = ext_rest;
                    if ext_tlv.tag != 0x30 {
                        return Err(der_err("X.509 extension entry must be a SEQUENCE"));
                    }
                    let (oid_tlv, f_rest) = read_tlv(ext_tlv.value)?;
                    if oid_tlv.tag != 0x06 {
                        return Err(der_err("X.509 extension missing OID"));
                    }
                    let (maybe_crit, after_maybe) = read_tlv(f_rest)?;
                    let (extn_value_tlv, ext_entry_trailing) = if maybe_crit.tag == 0x01 {
                        read_tlv(after_maybe)?
                    } else {
                        (maybe_crit, after_maybe)
                    };
                    if extn_value_tlv.tag != 0x04 || !ext_entry_trailing.is_empty() {
                        return Err(der_err("X.509 extension value must be an OCTET STRING"));
                    }
                    let val = extn_value_tlv.value;

                    if oid_tlv.value == OID_BASIC_CONSTRAINTS {
                        let (bc_seq, bc_trailing) = read_tlv(val)?;
                        if bc_seq.tag != 0x30 || !bc_trailing.is_empty() {
                            return Err(der_err("BasicConstraints must be a single SEQUENCE"));
                        }
                        let mut bc_cursor = bc_seq.value;
                        if !bc_cursor.is_empty() {
                            let (first_bc, bc_rest) = read_tlv(bc_cursor)?;
                            if first_bc.tag == 0x01 {
                                if first_bc.value == [0xFF] {
                                    is_ca = true;
                                } else if first_bc.value != [0x00] {
                                    return Err(der_err("Invalid DER BOOLEAN in BasicConstraints"));
                                }
                                bc_cursor = bc_rest;
                            }
                            if !bc_cursor.is_empty() {
                                let (pl_tlv, pl_trailing) = read_tlv(bc_cursor)?;
                                if pl_tlv.tag != 0x02 || !pl_trailing.is_empty() {
                                    return Err(der_err(
                                        "BasicConstraints pathLenConstraint must be an INTEGER",
                                    ));
                                }
                                if !is_ca {
                                    return Err(der_err(
                                        "BasicConstraints pathLenConstraint present when cA=false",
                                    ));
                                }
                                path_len_constraint = Some(parse_non_negative_u32(pl_tlv.value)?);
                            }
                        }
                    } else if oid_tlv.value == OID_EXTENDED_KEY_USAGE {
                        has_eku_extension = true;
                        let (eku_seq, eku_trailing) = read_tlv(val)?;
                        if eku_seq.tag != 0x30 || !eku_trailing.is_empty() {
                            return Err(der_err("ExtendedKeyUsage must be a single SEQUENCE"));
                        }
                        let mut ec = eku_seq.value;
                        while !ec.is_empty() {
                            let (kp_tlv, rest_kp) = read_tlv(ec)?;
                            ec = rest_kp;
                            if kp_tlv.tag != 0x06 {
                                return Err(der_err("ExtendedKeyUsage entry must be an OID"));
                            }
                            if kp_tlv.value == OID_EKU_CODE_SIGNING {
                                has_code_signing_eku = true;
                            }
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
            not_before,
            not_after,
            subject_der,
            spki,
            is_ca,
            path_len_constraint,
            has_eku_extension,
            has_code_signing_eku,
            san_uris,
            fulcio_oidc_issuer,
        })
    }
}

fn parse_non_negative_u32(int_bytes: &[u8]) -> SigstoreResult<u32> {
    if int_bytes.is_empty() || (int_bytes[0] & 0x80) != 0 {
        return Err(der_err("DER INTEGER must be non-negative"));
    }
    let trimmed = if int_bytes.len() > 1 && int_bytes[0] == 0x00 {
        &int_bytes[1..]
    } else {
        int_bytes
    };
    if trimmed.len() > 4 {
        return Err(der_err("DER INTEGER exceeds u32 range"));
    }
    let mut val = 0u32;
    for &b in trimmed {
        val = (val << 8) | u32::from(b);
    }
    Ok(val)
}

fn parse_x509_validity(
    validity_tlv: &DerTlv<'_>,
) -> SigstoreResult<(DateTime<Utc>, DateTime<Utc>)> {
    if validity_tlv.tag != 0x30 {
        return Err(der_err("X.509 Validity must be a SEQUENCE"));
    }
    let (nb_tlv, rest) = read_tlv(validity_tlv.value)?;
    let (na_tlv, trailing) = read_tlv(rest)?;
    if !trailing.is_empty() {
        return Err(der_err("Trailing bytes in X.509 Validity SEQUENCE"));
    }
    let not_before = parse_x509_time(&nb_tlv)?;
    let not_after = parse_x509_time(&na_tlv)?;
    if not_before > not_after {
        return Err(der_err("X.509 Validity notBefore is after notAfter"));
    }
    Ok((not_before, not_after))
}

fn parse_ascii_digits(bytes: &[u8]) -> SigstoreResult<u32> {
    let s = std::str::from_utf8(bytes).map_err(|_| der_err("Non-ASCII digits in X.509 Time"))?;
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(der_err("Invalid digit in X.509 Time"));
    }
    s.parse::<u32>()
        .map_err(|_| der_err("Failed parsing numeric field in X.509 Time"))
}

/// Parses RFC 5280 `Time ::= CHOICE { utcTime UTCTime (0x17), generalTime GeneralizedTime (0x18) }`.
fn parse_x509_time(tlv: &DerTlv<'_>) -> SigstoreResult<DateTime<Utc>> {
    let b = tlv.value;
    let (year, rest) = match tlv.tag {
        0x17 => {
            // UTCTime: YYMMDDHHMMSSZ (13 bytes)
            if b.len() != 13 || b[12] != b'Z' {
                return Err(der_err("UTCTime must be YYMMDDHHMMSSZ"));
            }
            let yy = parse_ascii_digits(&b[0..2])? as i32;
            let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
            (year, &b[2..12])
        }
        0x18 => {
            // GeneralizedTime: YYYYMMDDHHMMSSZ (15 bytes)
            if b.len() != 15 || b[14] != b'Z' {
                return Err(der_err("GeneralizedTime must be YYYYMMDDHHMMSSZ"));
            }
            let year = parse_ascii_digits(&b[0..4])? as i32;
            (year, &b[4..14])
        }
        _ => {
            return Err(der_err(
                "X.509 Time must be UTCTime (0x17) or GeneralizedTime (0x18)",
            ));
        }
    };

    let month = parse_ascii_digits(&rest[0..2])?;
    let day = parse_ascii_digits(&rest[2..4])?;
    let hour = parse_ascii_digits(&rest[4..6])?;
    let minute = parse_ascii_digits(&rest[6..8])?;
    let second = parse_ascii_digits(&rest[8..10])?;

    let date = NaiveDate::from_ymd_opt(year, month, day)
        .ok_or_else(|| der_err("Invalid calendar date in X.509 Time"))?;
    let naive_dt = date
        .and_hms_opt(hour, minute, second)
        .ok_or_else(|| der_err("Invalid clock time in X.509 Time"))?;
    Ok(DateTime::<Utc>::from_naive_utc_and_offset(naive_dt, Utc))
}

fn verify_x509_signature(cert: &ParsedX509, issuer_spki: &ParsedSpki) -> SigstoreResult<()> {
    let alg: &'static dyn ring::signature::VerificationAlgorithm =
        match (cert.sig_alg, issuer_spki.alg) {
            (SigAlg::EcdsaP256Sha256, SigAlg::EcdsaP256Sha256) => &ECDSA_P256_SHA256_ASN1,
            (SigAlg::EcdsaP384Sha384, SigAlg::EcdsaP384Sha384) => &ECDSA_P384_SHA384_ASN1,
            (SigAlg::Ed25519, SigAlg::Ed25519) => &ED25519,
            _ => {
                return Err(err(
                    "X.509 certificate signature algorithm does not match issuer public key",
                ));
            }
        };
    let verifier = UnparsedPublicKey::new(alg, &issuer_spki.public_key_bytes);
    verifier
        .verify(&cert.tbs_raw, &cert.signature_bytes)
        .map_err(|_| err("X.509 certificate chain signature verification failed"))
}

fn verify_signature_with_spki(spki: &ParsedSpki, msg: &[u8], sig: &[u8]) -> SigstoreResult<()> {
    let alg: &'static dyn ring::signature::VerificationAlgorithm = match spki.alg {
        SigAlg::EcdsaP256Sha256 => &ECDSA_P256_SHA256_ASN1,
        SigAlg::EcdsaP384Sha384 => &ECDSA_P384_SHA384_ASN1,
        SigAlg::Ed25519 => &ED25519,
    };
    let verifier = UnparsedPublicKey::new(alg, &spki.public_key_bytes);
    verifier
        .verify(msg, sig)
        .map_err(|_| err("Sigstore cryptographic signature verification failed"))
}

fn parse_sig_alg_id(tlv: &DerTlv<'_>) -> SigstoreResult<SigAlg> {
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

fn read_tlv(input: &[u8]) -> SigstoreResult<(DerTlv<'_>, &[u8])> {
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

fn der_err(msg: &str) -> SigstoreError {
    err(format!("Invalid X.509 DER: {msg}"))
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    pub const DEFAULT_INTEGRATED_TIME: i64 = 1_780_000_000; // 2026-05-28T16:53:20Z

    pub fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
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

    pub fn der_seq(items: &[&[u8]]) -> Vec<u8> {
        let mut body = Vec::new();
        for item in items {
            body.extend_from_slice(item);
        }
        der_tlv(0x30, &body)
    }

    pub fn der_bit_string(bytes: &[u8]) -> Vec<u8> {
        let mut content = Vec::with_capacity(bytes.len() + 1);
        content.push(0x00);
        content.extend_from_slice(bytes);
        der_tlv(0x03, &content)
    }

    pub fn der_oid(oid: &[u8]) -> Vec<u8> {
        der_tlv(0x06, oid)
    }

    pub fn der_p256_spki(pub_bytes: &[u8]) -> Vec<u8> {
        let alg = der_seq(&[&der_oid(OID_EC_PUBLIC_KEY), &der_oid(OID_SECP256R1)]);
        der_seq(&[&alg, &der_bit_string(pub_bytes)])
    }

    pub fn der_name(cn: &str) -> Vec<u8> {
        let cn_oid = der_oid(&[0x55, 0x04, 0x03]);
        let val = der_tlv(0x0C, cn.as_bytes());
        let atv = der_seq(&[&cn_oid, &val]);
        let rdn = der_tlv(0x31, &atv);
        der_seq(&[&rdn])
    }

    pub fn der_ext(oid: &[u8], value_bytes: &[u8]) -> Vec<u8> {
        let o = der_oid(oid);
        let oct = der_tlv(0x04, value_bytes);
        der_seq(&[&o, &oct])
    }

    #[derive(Debug, Clone)]
    pub struct TestCertOptions<'a> {
        pub issuer_cn: &'a str,
        pub subject_cn: &'a str,
        pub is_ca: bool,
        pub path_len: Option<u8>,
        pub include_code_signing_eku: bool,
        pub include_empty_eku: bool,
        pub san_uri: Option<&'a str>,
        pub oidc_issuer: Option<&'a str>,
        pub not_before_tlv: (u8, &'a [u8]),
        pub not_after_tlv: (u8, &'a [u8]),
        pub mismatch_outer_sig_alg: bool,
        pub append_trailing_bytes: bool,
    }

    impl<'a> Default for TestCertOptions<'a> {
        fn default() -> Self {
            Self {
                issuer_cn: "Test Fulcio Root CA",
                subject_cn: "Test Leaf",
                is_ca: false,
                path_len: None,
                include_code_signing_eku: true,
                include_empty_eku: false,
                san_uri: None,
                oidc_issuer: Some(GITHUB_ACTIONS_OIDC_ISSUER),
                not_before_tlv: (0x17, b"260101000000Z"),
                not_after_tlv: (0x17, b"270101000000Z"),
                mismatch_outer_sig_alg: false,
                append_trailing_bytes: false,
            }
        }
    }

    pub fn build_test_cert(
        subject_pub: &[u8],
        signer: &EcdsaKeyPair,
        opts: &TestCertOptions<'_>,
    ) -> Vec<u8> {
        let rng = SystemRandom::new();
        let version = der_tlv(0xA0, &der_tlv(0x02, &[0x02]));
        let serial = der_tlv(0x02, &[0x01]);
        let tbs_sig_alg = der_seq(&[&der_oid(OID_ECDSA_SHA256)]);
        let outer_sig_alg = if opts.mismatch_outer_sig_alg {
            der_seq(&[&der_oid(OID_ECDSA_SHA384)])
        } else {
            tbs_sig_alg.clone()
        };
        let issuer = der_name(opts.issuer_cn);
        let validity = der_seq(&[
            &der_tlv(opts.not_before_tlv.0, opts.not_before_tlv.1),
            &der_tlv(opts.not_after_tlv.0, opts.not_after_tlv.1),
        ]);
        let subject = der_name(opts.subject_cn);
        let spki = der_p256_spki(subject_pub);

        let mut exts = Vec::new();
        if opts.is_ca {
            let ca_bool = der_tlv(0x01, &[0xFF]);
            let bc = if let Some(pl) = opts.path_len {
                let pl_int = der_tlv(0x02, &[pl]);
                der_seq(&[&ca_bool, &pl_int])
            } else {
                der_seq(&[&ca_bool])
            };
            exts.push(der_ext(OID_BASIC_CONSTRAINTS, &bc));
        }
        if opts.include_code_signing_eku {
            let eku = der_seq(&[&der_oid(OID_EKU_CODE_SIGNING)]);
            exts.push(der_ext(OID_EXTENDED_KEY_USAGE, &eku));
        } else if opts.include_empty_eku {
            // Non-codeSigning EKU (serverAuth 1.3.6.1.5.5.7.3.1)
            let server_auth = der_oid(&[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01]);
            let eku = der_seq(&[&server_auth]);
            exts.push(der_ext(OID_EXTENDED_KEY_USAGE, &eku));
        }
        if let Some(uri) = opts.san_uri {
            let san_seq = der_seq(&[&der_tlv(0x86, uri.as_bytes())]);
            exts.push(der_ext(OID_SAN, &san_seq));
        }
        if let Some(iss) = opts.oidc_issuer {
            let v2_utf8 = der_tlv(0x0C, iss.as_bytes());
            exts.push(der_ext(OID_FULCIO_ISSUER_V2, &v2_utf8));
        }
        let ext_refs: Vec<&[u8]> = exts.iter().map(Vec::as_slice).collect();
        let exts_seq = der_seq(&ext_refs);
        let exts_wrapped = der_tlv(0xA3, &exts_seq);

        let tbs = der_seq(&[
            &version,
            &serial,
            &tbs_sig_alg,
            &issuer,
            &validity,
            &subject,
            &spki,
            &exts_wrapped,
        ]);
        let sig = signer.sign(&rng, &tbs).expect("sign cert");
        let sig_bits = der_bit_string(sig.as_ref());

        if opts.append_trailing_bytes {
            let extra = der_tlv(0x05, &[]);
            der_seq(&[&tbs, &outer_sig_alg, &sig_bits, &extra])
        } else {
            der_seq(&[&tbs, &outer_sig_alg, &sig_bits])
        }
    }

    pub struct SyntheticBundleParams<'a> {
        pub payload: &'a [u8],
        pub san_uri: &'a str,
        pub oidc_issuer: &'a str,
        pub integrated_time: i64,
        pub ca_valid_for: ValidForWindow,
        pub rekor_valid_for: ValidForWindow,
        pub leaf_not_before: (u8, &'a [u8]),
        pub leaf_not_after: (u8, &'a [u8]),
    }

    impl<'a> SyntheticBundleParams<'a> {
        pub fn standard(payload: &'a [u8], san_uri: &'a str, oidc_issuer: &'a str) -> Self {
            Self {
                payload,
                san_uri,
                oidc_issuer,
                integrated_time: DEFAULT_INTEGRATED_TIME,
                ca_valid_for: ValidForWindow::default(),
                rekor_valid_for: ValidForWindow::default(),
                leaf_not_before: (0x17, b"260101000000Z"),
                leaf_not_after: (0x17, b"270101000000Z"),
            }
        }
    }

    pub fn build_synthetic_sigstore_bundle(
        payload: &[u8],
        san_uri: &str,
        oidc_issuer: &str,
    ) -> (SigstoreTrustRoot, Vec<u8>) {
        build_synthetic_sigstore_bundle_with_params(&SyntheticBundleParams::standard(
            payload,
            san_uri,
            oidc_issuer,
        ))
    }

    pub fn build_synthetic_sigstore_bundle_with_params(
        params: &SyntheticBundleParams<'_>,
    ) -> (SigstoreTrustRoot, Vec<u8>) {
        let rng = SystemRandom::new();
        let ca_doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let ca_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, ca_doc.as_ref(), &rng)
                .unwrap();

        let leaf_doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let leaf_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, leaf_doc.as_ref(), &rng)
                .unwrap();

        let rekor_doc =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let rekor_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, rekor_doc.as_ref(), &rng)
                .unwrap();

        let ca_der = build_test_cert(
            ca_kp.public_key().as_ref(),
            &ca_kp,
            &TestCertOptions {
                issuer_cn: "Test Fulcio Root CA",
                subject_cn: "Test Fulcio Root CA",
                is_ca: true,
                include_code_signing_eku: false,
                san_uri: None,
                oidc_issuer: None,
                not_before_tlv: (0x18, b"20210101000000Z"),
                not_after_tlv: (0x18, b"20350101000000Z"),
                ..Default::default()
            },
        );
        let leaf_der = build_test_cert(
            leaf_kp.public_key().as_ref(),
            &ca_kp,
            &TestCertOptions {
                issuer_cn: "Test Fulcio Root CA",
                subject_cn: "Test Leaf",
                is_ca: false,
                include_code_signing_eku: true,
                san_uri: Some(params.san_uri),
                oidc_issuer: Some(params.oidc_issuer),
                not_before_tlv: params.leaf_not_before,
                not_after_tlv: params.leaf_not_after,
                ..Default::default()
            },
        );

        let bundle = build_bundle_from_parts(
            params.payload,
            std::slice::from_ref(&leaf_der),
            &leaf_kp,
            &rekor_kp,
            params.integrated_time,
        );

        let rekor_spki_der = der_p256_spki(rekor_kp.public_key().as_ref());
        let log_id_bytes = {
            let mut h = Sha256::new();
            h.update(&rekor_spki_der);
            h.finalize().to_vec()
        };

        let trust_root = SigstoreTrustRoot {
            fulcio_cas: vec![TrustedFulcioCa {
                certs_der: vec![ca_der],
                valid_for: params.ca_valid_for.clone(),
            }],
            rekor_keys: vec![TrustedRekorKey {
                log_id_hex: hex::encode(&log_id_bytes),
                spki_der: rekor_spki_der,
                valid_for: params.rekor_valid_for.clone(),
            }],
        };

        (trust_root, bundle)
    }

    pub fn build_bundle_from_parts(
        payload: &[u8],
        cert_chain_der: &[Vec<u8>],
        leaf_kp: &EcdsaKeyPair,
        rekor_kp: &EcdsaKeyPair,
        integrated_time: i64,
    ) -> Vec<u8> {
        let rng = SystemRandom::new();
        let leaf_der = &cert_chain_der[0];
        let payload_sig = leaf_kp.sign(&rng, payload).unwrap();
        let payload_sha = {
            let mut h = Sha256::new();
            h.update(payload);
            h.finalize().to_vec()
        };
        let payload_sha_hex = hex::encode(&payload_sha);

        let rekor_spki_der = der_p256_spki(rekor_kp.public_key().as_ref());
        let log_id_bytes = {
            let mut h = Sha256::new();
            h.update(&rekor_spki_der);
            h.finalize().to_vec()
        };
        let log_id_hex = hex::encode(&log_id_bytes);

        let body_json = serde_json::json!({
            "apiVersion": "0.0.1",
            "kind": "hashedrekord",
            "spec": {
                "data": { "hash": { "algorithm": "sha256", "value": payload_sha_hex } },
                "signature": {
                    "content": BASE64.encode(payload_sig.as_ref()),
                    "publicKey": { "content": BASE64.encode(leaf_der) }
                }
            }
        });
        let body_b64 = BASE64.encode(serde_json::to_vec(&body_json).unwrap());
        let canonical = format!(
            r#"{{"body":{},"integratedTime":{},"logID":{},"logIndex":42}}"#,
            serde_json::to_string(&body_b64).unwrap(),
            integrated_time,
            serde_json::to_string(&log_id_hex).unwrap()
        );
        let set_sig = rekor_kp.sign(&rng, canonical.as_bytes()).unwrap();

        let certs_json: Vec<Value> = cert_chain_der
            .iter()
            .map(|der| serde_json::json!({ "rawBytes": BASE64.encode(der) }))
            .collect();

        serde_json::to_vec(&serde_json::json!({
            "mediaType": "application/vnd.dev.sigstore.bundle+json;version=0.2",
            "verificationMaterial": {
                "x509CertificateChain": {
                    "certificates": certs_json
                },
                "tlogEntries": [{
                    "logIndex": "42",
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
                    "digest": BASE64.encode(&payload_sha)
                },
                "signature": BASE64.encode(payload_sig.as_ref())
            }
        }))
        .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    fn resign_rekor_entry(
        bundle_bytes: &[u8],
        rekor_kp: &EcdsaKeyPair,
        mutate: impl FnOnce(&mut Value),
    ) -> Vec<u8> {
        let rng = SystemRandom::new();
        let mut bundle: Value = serde_json::from_slice(bundle_bytes).unwrap();
        mutate(&mut bundle);

        let entry = &mut bundle["verificationMaterial"]["tlogEntries"][0];
        let body_b64 = entry["canonicalizedBody"].as_str().unwrap().to_string();
        let integrated_time: i64 = entry["integratedTime"].as_str().unwrap().parse().unwrap();
        let log_index: i64 = entry["logIndex"].as_str().unwrap().parse().unwrap();
        let log_id_bytes = BASE64
            .decode(entry["logId"]["keyId"].as_str().unwrap())
            .unwrap();
        let log_id_hex = hex::encode(log_id_bytes);

        let canonical = format!(
            r#"{{"body":{},"integratedTime":{},"logID":{},"logIndex":{}}}"#,
            serde_json::to_string(&body_b64).unwrap(),
            integrated_time,
            serde_json::to_string(&log_id_hex).unwrap(),
            log_index
        );
        let set_sig = rekor_kp.sign(&rng, canonical.as_bytes()).unwrap();
        entry["inclusionPromise"]["signedEntryTimestamp"] =
            Value::String(BASE64.encode(set_sig.as_ref()));

        serde_json::to_vec(&bundle).unwrap()
    }

    #[test]
    fn embedded_sigstore_public_good_root_parses_valid_for_and_retired_ca_window() {
        let root = SigstoreTrustRoot::embedded_public_good().expect("embedded root must parse");
        assert!(root.fulcio_cas.len() >= 2);
        assert!(root.rekor_keys.len() >= 2);

        // CA #0 in official Sigstore Public Good root is retired at 2022-12-31T23:59:59.999Z
        let retired_ca = &root.fulcio_cas[0];
        assert!(retired_ca.valid_for.end.is_some());
        assert!(retired_ca.valid_for.contains_unix_secs(1_672_531_199)); // 2022-12-31T23:59:59Z
        assert!(!retired_ca.valid_for.contains_unix_secs(1_672_531_200)); // 2023-01-01T00:00:00Z
        assert!(
            !retired_ca
                .valid_for
                .contains_unix_secs(DEFAULT_INTEGRATED_TIME)
        );

        // CA #1 is active from 2022-04-13 onward with [intermediate, root]
        let active_ca = &root.fulcio_cas[1];
        assert!(active_ca.valid_for.end.is_none());
        assert!(
            active_ca
                .valid_for
                .contains_unix_secs(DEFAULT_INTEGRATED_TIME)
        );
        assert!(active_ca.certs_der.len() >= 2);

        // Verify all embedded CA certs and Rekor SPKIs parse strictly (including Validity & BasicConstraints)
        for ca in &root.fulcio_cas {
            for der in &ca.certs_der {
                let cert = ParsedX509::parse(der).unwrap();
                assert!(cert.is_ca);
                assert!(cert.not_before < cert.not_after);
            }
        }
        for rk in &root.rekor_keys {
            let _ = ParsedSpki::parse(&rk.spki_der).unwrap();
            assert!(rk.valid_for.start.is_some());
        }

        // Verify real Fulcio intermediate chains to Fulcio root at 2026 integratedTime
        let inter = active_ca.certs_der[0].clone();
        let root_only = TrustedFulcioCa {
            certs_der: vec![active_ca.certs_der[1].clone()],
            valid_for: active_ca.valid_for.clone(),
        };
        verify_cert_chain_against_trust_root(&[inter], &[root_only], DEFAULT_INTEGRATED_TIME)
            .unwrap();
    }

    #[test]
    fn rejects_expired_leaf_integrated_time_out_of_window_retired_ca_and_rekor_window() {
        let payload = b"deadbeef  botseat-darwin-arm64\n";
        let san = "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v0.1.0";
        let id = SigstoreIdentity::cli_release("jingyi0605/BotSeat", "v0.1.0").unwrap();

        // 1. Valid bundle with GeneralizedTime & UTCTime succeeds
        let (root, valid_bundle) =
            build_synthetic_sigstore_bundle(payload, san, GITHUB_ACTIONS_OIDC_ISSUER);
        verify_sigstore_bundle_with_root(&valid_bundle, payload, &id, &root).unwrap();

        // 2. Expired leaf certificate (notAfter 2025-01-01 < integratedTime 2026-05-28) -> REJECTED
        let mut expired_params =
            SyntheticBundleParams::standard(payload, san, GITHUB_ACTIONS_OIDC_ISSUER);
        expired_params.leaf_not_before = (0x17, b"240101000000Z");
        expired_params.leaf_not_after = (0x17, b"250101000000Z");
        let (exp_root, exp_bundle) = build_synthetic_sigstore_bundle_with_params(&expired_params);
        let err =
            verify_sigstore_bundle_with_root(&exp_bundle, payload, &id, &exp_root).unwrap_err();
        assert!(err.0.contains("validity window"), "unexpected err: {err}");

        // 3. integratedTime BEFORE leaf notBefore -> REJECTED
        let mut early_params =
            SyntheticBundleParams::standard(payload, san, GITHUB_ACTIONS_OIDC_ISSUER);
        early_params.leaf_not_before = (0x18, b"20260601000000Z"); // GeneralizedTime 2026-06-01
        early_params.leaf_not_after = (0x18, b"20260602000000Z");
        early_params.integrated_time = 1_780_000_000; // 2026-05-28
        let (early_root, early_bundle) = build_synthetic_sigstore_bundle_with_params(&early_params);
        assert!(
            verify_sigstore_bundle_with_root(&early_bundle, payload, &id, &early_root).is_err()
        );

        // 4. Retired Fulcio CA matching the exact embedded trusted root validFor.end (2022-12-31T23:59:59.999Z)
        let embedded = SigstoreTrustRoot::embedded_public_good().unwrap();
        let retired_window = embedded.fulcio_cas[0].valid_for.clone();
        let mut retired_params =
            SyntheticBundleParams::standard(payload, san, GITHUB_ACTIONS_OIDC_ISSUER);
        retired_params.ca_valid_for = retired_window;
        let (ret_root, ret_bundle) = build_synthetic_sigstore_bundle_with_params(&retired_params);
        let err_ret =
            verify_sigstore_bundle_with_root(&ret_bundle, payload, &id, &ret_root).unwrap_err();
        assert!(err_ret.0.contains("validFor"), "unexpected err: {err_ret}");

        // 5. integratedTime outside Rekor key validFor window -> REJECTED
        let mut rekor_win_params =
            SyntheticBundleParams::standard(payload, san, GITHUB_ACTIONS_OIDC_ISSUER);
        rekor_win_params.rekor_valid_for = ValidForWindow {
            start: Some(
                DateTime::parse_from_rfc3339("2021-01-12T11:53:27Z")
                    .unwrap()
                    .with_timezone(&Utc),
            ),
            end: Some(
                DateTime::parse_from_rfc3339("2025-01-01T00:00:00Z")
                    .unwrap()
                    .with_timezone(&Utc),
            ),
        };
        let (rk_root, rk_bundle) = build_synthetic_sigstore_bundle_with_params(&rekor_win_params);
        let err_rk =
            verify_sigstore_bundle_with_root(&rk_bundle, payload, &id, &rk_root).unwrap_err();
        assert!(err_rk.0.contains("validFor"), "unexpected err: {err_rk}");
    }

    #[test]
    fn rejects_cross_version_replay_and_non_release_workflow_identities() {
        let payload = b"deadbeef  botseat-darwin-arm64\n";
        let san_v010 = "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v0.1.0";
        let (root, bundle_v010) =
            build_synthetic_sigstore_bundle(payload, san_v010, GITHUB_ACTIONS_OIDC_ISSUER);

        // Valid for v0.1.0 (both "v0.1.0" and "0.1.0")
        let id_v010 = SigstoreIdentity::cli_release("jingyi0605/BotSeat", "v0.1.0").unwrap();
        let id_010 = SigstoreIdentity::cli_release("jingyi0605/BotSeat", "0.1.0").unwrap();
        verify_sigstore_bundle_with_root(&bundle_v010, payload, &id_v010, &root).unwrap();
        verify_sigstore_bundle_with_root(&bundle_v010, payload, &id_010, &root).unwrap();

        // Cross-version replay: valid v0.1.0 bundle MUST be rejected when downloading v0.2.0!
        let id_v020 = SigstoreIdentity::cli_release("jingyi0605/BotSeat", "v0.2.0").unwrap();
        let err_replay =
            verify_sigstore_bundle_with_root(&bundle_v010, payload, &id_v020, &root).unwrap_err();
        assert!(
            err_replay.0.contains("SAN URI"),
            "unexpected err: {err_replay}"
        );

        // Non-release workflow identity (e.g., ci.yml) MUST be rejected!
        let san_ci =
            "https://github.com/jingyi0605/BotSeat/.github/workflows/ci.yml@refs/tags/v0.1.0";
        let (ci_root, ci_bundle) =
            build_synthetic_sigstore_bundle(payload, san_ci, GITHUB_ACTIONS_OIDC_ISSUER);
        assert!(verify_sigstore_bundle_with_root(&ci_bundle, payload, &id_v010, &ci_root).is_err());

        // Branch ref instead of tag ref MUST be rejected!
        let san_branch = "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/heads/main";
        let (br_root, br_bundle) =
            build_synthetic_sigstore_bundle(payload, san_branch, GITHUB_ACTIONS_OIDC_ISSUER);
        assert!(verify_sigstore_bundle_with_root(&br_bundle, payload, &id_v010, &br_root).is_err());
    }

    #[test]
    fn rejects_rekor_and_x509_hardening_violations_without_panicking() {
        let rng = SystemRandom::new();
        let ca_doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let ca_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, ca_doc.as_ref(), &rng)
                .unwrap();
        let leaf_doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let leaf_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, leaf_doc.as_ref(), &rng)
                .unwrap();
        let rekor_doc =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let rekor_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, rekor_doc.as_ref(), &rng)
                .unwrap();

        let payload = b"payload-for-hardening-checks";
        let san = "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v0.1.0";
        let id = SigstoreIdentity::cli_release("jingyi0605/BotSeat", "v0.1.0").unwrap();

        let ca_der = build_test_cert(
            ca_kp.public_key().as_ref(),
            &ca_kp,
            &TestCertOptions {
                issuer_cn: "Root CA",
                subject_cn: "Root CA",
                is_ca: true,
                include_code_signing_eku: false,
                oidc_issuer: None,
                ..Default::default()
            },
        );
        let leaf_der = build_test_cert(
            leaf_kp.public_key().as_ref(),
            &ca_kp,
            &TestCertOptions {
                issuer_cn: "Root CA",
                subject_cn: "Leaf",
                san_uri: Some(san),
                ..Default::default()
            },
        );

        let rekor_spki = der_p256_spki(rekor_kp.public_key().as_ref());
        let log_id_hex = sha256_hex(&rekor_spki);
        let trust_root = SigstoreTrustRoot {
            fulcio_cas: vec![TrustedFulcioCa {
                certs_der: vec![ca_der.clone()],
                valid_for: ValidForWindow::default(),
            }],
            rekor_keys: vec![TrustedRekorKey {
                log_id_hex,
                spki_der: rekor_spki,
                valid_for: ValidForWindow::default(),
            }],
        };

        let base_bundle = build_bundle_from_parts(
            payload,
            std::slice::from_ref(&leaf_der),
            &leaf_kp,
            &rekor_kp,
            DEFAULT_INTEGRATED_TIME,
        );
        verify_sigstore_bundle_with_root(&base_bundle, payload, &id, &trust_root).unwrap();

        // 1. Bad messageDigest.algorithm ("SHA2_512") -> REJECTED
        let mut bad_md: Value = serde_json::from_slice(&base_bundle).unwrap();
        bad_md["messageSignature"]["messageDigest"]["algorithm"] = Value::String("SHA2_512".into());
        assert!(
            verify_sigstore_bundle_with_root(
                &serde_json::to_vec(&bad_md).unwrap(),
                payload,
                &id,
                &trust_root
            )
            .is_err()
        );

        // 2. Wrong Rekor body kind ("rekord" instead of "hashedrekord") -> REJECTED
        let bad_kind = resign_rekor_entry(&base_bundle, &rekor_kp, |b| {
            let body_b64 = b["verificationMaterial"]["tlogEntries"][0]["canonicalizedBody"]
                .as_str()
                .unwrap();
            let mut body: Value =
                serde_json::from_slice(&BASE64.decode(body_b64).unwrap()).unwrap();
            body["kind"] = Value::String("rekord".into());
            b["verificationMaterial"]["tlogEntries"][0]["canonicalizedBody"] =
                Value::String(BASE64.encode(serde_json::to_vec(&body).unwrap()));
        });
        assert!(verify_sigstore_bundle_with_root(&bad_kind, payload, &id, &trust_root).is_err());

        // 3. Wrong Rekor hash algorithm ("sha512" instead of "sha256") -> REJECTED
        let bad_halg = resign_rekor_entry(&base_bundle, &rekor_kp, |b| {
            let body_b64 = b["verificationMaterial"]["tlogEntries"][0]["canonicalizedBody"]
                .as_str()
                .unwrap();
            let mut body: Value =
                serde_json::from_slice(&BASE64.decode(body_b64).unwrap()).unwrap();
            body["spec"]["data"]["hash"]["algorithm"] = Value::String("sha512".into());
            b["verificationMaterial"]["tlogEntries"][0]["canonicalizedBody"] =
                Value::String(BASE64.encode(serde_json::to_vec(&body).unwrap()));
        });
        assert!(verify_sigstore_bundle_with_root(&bad_halg, payload, &id, &trust_root).is_err());

        // 4. Mismatched Rekor spec.signature.content != messageSignature.signature -> REJECTED
        let bad_sig_content = resign_rekor_entry(&base_bundle, &rekor_kp, |b| {
            let body_b64 = b["verificationMaterial"]["tlogEntries"][0]["canonicalizedBody"]
                .as_str()
                .unwrap();
            let mut body: Value =
                serde_json::from_slice(&BASE64.decode(body_b64).unwrap()).unwrap();
            body["spec"]["signature"]["content"] = Value::String(BASE64.encode(b"other-sig"));
            b["verificationMaterial"]["tlogEntries"][0]["canonicalizedBody"] =
                Value::String(BASE64.encode(serde_json::to_vec(&body).unwrap()));
        });
        assert!(
            verify_sigstore_bundle_with_root(&bad_sig_content, payload, &id, &trust_root).is_err()
        );

        // 5. Inverted PEM markers in decode_pem_cert must NOT panic!
        let inverted_pem = b"-----END CERTIFICATE-----\nAAAA\n-----BEGIN CERTIFICATE-----";
        assert!(decode_pem_cert(inverted_pem).is_err());

        // 6. Trailing DER bytes after signatureValue -> REJECTED
        let trailing_leaf = build_test_cert(
            leaf_kp.public_key().as_ref(),
            &ca_kp,
            &TestCertOptions {
                issuer_cn: "Root CA",
                subject_cn: "Leaf",
                san_uri: Some(san),
                append_trailing_bytes: true,
                ..Default::default()
            },
        );
        assert!(ParsedX509::parse(&trailing_leaf).is_err());

        // 7. Mismatched tbs.signature vs outer signatureAlgorithm -> REJECTED
        let mismatch_leaf = build_test_cert(
            leaf_kp.public_key().as_ref(),
            &ca_kp,
            &TestCertOptions {
                issuer_cn: "Root CA",
                subject_cn: "Leaf",
                san_uri: Some(san),
                mismatch_outer_sig_alg: true,
                ..Default::default()
            },
        );
        assert!(ParsedX509::parse(&mismatch_leaf).is_err());

        // 8. Leaf missing ExtendedKeyUsage codeSigning -> REJECTED
        let no_eku_leaf = build_test_cert(
            leaf_kp.public_key().as_ref(),
            &ca_kp,
            &TestCertOptions {
                issuer_cn: "Root CA",
                subject_cn: "Leaf",
                include_code_signing_eku: false,
                include_empty_eku: true,
                san_uri: Some(san),
                ..Default::default()
            },
        );
        let no_eku_bundle = build_bundle_from_parts(
            payload,
            &[no_eku_leaf],
            &leaf_kp,
            &rekor_kp,
            DEFAULT_INTEGRATED_TIME,
        );
        assert!(
            verify_sigstore_bundle_with_root(&no_eku_bundle, payload, &id, &trust_root).is_err()
        );

        // 9. BasicConstraints pathLenConstraint=0 violated by leaf -> intermediate -> root(pathLen=0)
        let inter_doc =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let inter_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, inter_doc.as_ref(), &rng)
                .unwrap();
        let strict_root_der = build_test_cert(
            ca_kp.public_key().as_ref(),
            &ca_kp,
            &TestCertOptions {
                issuer_cn: "Strict Root",
                subject_cn: "Strict Root",
                is_ca: true,
                path_len: Some(0),
                include_code_signing_eku: false,
                oidc_issuer: None,
                ..Default::default()
            },
        );
        let inter_der = build_test_cert(
            inter_kp.public_key().as_ref(),
            &ca_kp,
            &TestCertOptions {
                issuer_cn: "Strict Root",
                subject_cn: "Sub Intermediate",
                is_ca: true,
                path_len: Some(0),
                include_code_signing_eku: true,
                oidc_issuer: None,
                ..Default::default()
            },
        );
        let leaf_under_inter = build_test_cert(
            leaf_kp.public_key().as_ref(),
            &inter_kp,
            &TestCertOptions {
                issuer_cn: "Sub Intermediate",
                subject_cn: "Leaf",
                san_uri: Some(san),
                ..Default::default()
            },
        );
        let strict_root = SigstoreTrustRoot {
            fulcio_cas: vec![TrustedFulcioCa {
                certs_der: vec![strict_root_der],
                valid_for: ValidForWindow::default(),
            }],
            rekor_keys: trust_root.rekor_keys.clone(),
        };
        let deep_bundle = build_bundle_from_parts(
            payload,
            &[leaf_under_inter, inter_der],
            &leaf_kp,
            &rekor_kp,
            DEFAULT_INTEGRATED_TIME,
        );
        let err_pl =
            verify_sigstore_bundle_with_root(&deep_bundle, payload, &id, &strict_root).unwrap_err();
        assert!(
            err_pl.0.contains("pathLenConstraint"),
            "unexpected err: {err_pl}"
        );
    }
}
