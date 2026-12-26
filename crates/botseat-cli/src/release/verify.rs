//! Strict Sigstore bundle (`.sigstore.json`) and `SHA256SUMS` verification for `botseat-cli`.
//!
//! Delegates all cryptographic Sigstore/X.509/Rekor verification to the shared
//! `botseat-sigstore` crate so `botseat-cli` and `botseat-desktop` enforce identical
//! trust roots, validity windows, exact workflow+tag identities, and Rekor/X.509 checks.

pub use botseat_sigstore::{
    CLI_RELEASE_WORKFLOW_FILENAME, GITHUB_ACTIONS_OIDC_ISSUER, SigstoreIdentity, SigstoreTrustRoot,
    sha256_hex,
};

use crate::compose::validate_compose_yaml;
use crate::errors::{CliError, CliResult, DeployErrorCode};

fn map_sigstore_err(err: botseat_sigstore::SigstoreError) -> CliError {
    CliError::new(DeployErrorCode::AssetVerificationFailed, err.0)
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

/// Verify a Sigstore bundle JSON (`.sigstore.json`) against `payload`, `expected_repository`,
/// and exact release `expected_version` (`cli-release.yml@refs/tags/v<version>`) using the
/// embedded Sigstore Public Good trust root.
pub fn verify_sigstore_bundle(
    bundle_bytes: &[u8],
    payload: &[u8],
    expected_repository: &str,
    expected_version: &str,
) -> CliResult<()> {
    let identity = SigstoreIdentity::cli_release(expected_repository, expected_version)
        .map_err(map_sigstore_err)?;
    botseat_sigstore::verify_sigstore_bundle(bundle_bytes, payload, &identity)
        .map_err(map_sigstore_err)
}

/// Verify a Sigstore bundle JSON against an explicit `SigstoreTrustRoot`.
/// NEVER accepts untrusted bundle-supplied `publicKey.rawBytes`!
pub fn verify_sigstore_bundle_with_root(
    bundle_bytes: &[u8],
    payload: &[u8],
    expected_repository: &str,
    expected_version: &str,
    trust_root: &SigstoreTrustRoot,
) -> CliResult<()> {
    let identity = SigstoreIdentity::cli_release(expected_repository, expected_version)
        .map_err(map_sigstore_err)?;
    botseat_sigstore::verify_sigstore_bundle_with_root(bundle_bytes, payload, &identity, trust_root)
        .map_err(map_sigstore_err)
}

/// Verify a Sigstore bundle against `SHA256SUMS` (unified release manifest signature) with
/// backward-compatible fallback to verifying a legacy per-asset `.sigstore.json` over `payload`.
/// Callers MUST verify `verify_sha256_sums(sums_text, asset_name, payload)` first.
fn verify_manifest_or_payload_sigstore_with_root(
    bundle_bytes: &[u8],
    sums_text: &str,
    payload: &[u8],
    expected_repository: &str,
    expected_version: &str,
    trust_root: &SigstoreTrustRoot,
) -> CliResult<()> {
    match verify_sigstore_bundle_with_root(
        bundle_bytes,
        sums_text.as_bytes(),
        expected_repository,
        expected_version,
        trust_root,
    ) {
        Ok(()) => Ok(()),
        Err(sums_err) => verify_sigstore_bundle_with_root(
            bundle_bytes,
            payload,
            expected_repository,
            expected_version,
            trust_root,
        )
        .map_err(|_| sums_err),
    }
}

fn verify_manifest_or_payload_sigstore(
    bundle_bytes: &[u8],
    sums_text: &str,
    payload: &[u8],
    expected_repository: &str,
    expected_version: &str,
) -> CliResult<()> {
    let trust_root = SigstoreTrustRoot::embedded_public_good().map_err(map_sigstore_err)?;
    verify_manifest_or_payload_sigstore_with_root(
        bundle_bytes,
        sums_text,
        payload,
        expected_repository,
        expected_version,
        &trust_root,
    )
}

/// Full release compose verification: YAML topology + SHA256SUMS + Sigstore signature (unless `--allow-unsigned`).
pub fn verify_compose_release(
    compose_bytes: &[u8],
    sums_text: &str,
    sigstore_bundle: Option<&[u8]>,
    expected_repository: &str,
    expected_version: &str,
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
        verify_manifest_or_payload_sigstore(
            bundle,
            sums_text,
            compose_bytes,
            expected_repository,
            expected_version,
        )?;
    }

    Ok(digest)
}

/// Verify any release artifact (such as staged CLI/daemon/web asset) with SHA256SUMS + Sigstore bundle.
pub fn verify_binary_release(
    asset_name: &str,
    payload: &[u8],
    sums_text: &str,
    sigstore_bundle: Option<&[u8]>,
    expected_repository: &str,
    expected_version: &str,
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
        verify_manifest_or_payload_sigstore(
            bundle,
            sums_text,
            payload,
            expected_repository,
            expected_version,
        )?;
    }
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::generate_dual_container_compose;
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use botseat_sigstore::test_support::{
        DEFAULT_INTEGRATED_TIME, TestCertOptions, build_bundle_from_parts,
        build_synthetic_sigstore_bundle, build_test_cert, der_p256_spki,
    };
    use botseat_sigstore::{TrustedFulcioCa, TrustedRekorKey, ValidForWindow};
    use ring::rand::SystemRandom;
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

    #[test]
    fn embedded_sigstore_public_good_trust_root_loads_cleanly() {
        let root = SigstoreTrustRoot::embedded_public_good().unwrap();
        assert!(root.fulcio_cas.len() >= 2);
        assert!(root.rekor_keys.len() >= 2);
    }

    #[test]
    fn verifies_full_ca_chain_exact_tag_san_oidc_rekor_set_and_rejects_forgeries() {
        let compose = generate_dual_container_compose("ghcr.io/jingyi0605");
        let payload = compose.as_bytes();

        let (trust_root, valid) = build_synthetic_sigstore_bundle(
            payload,
            "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v1.0.0",
            GITHUB_ACTIONS_OIDC_ISSUER,
        );

        // 1. Valid bundle succeeds for matching repo and version.
        verify_sigstore_bundle_with_root(
            &valid,
            payload,
            "jingyi0605/BotSeat",
            "v1.0.0",
            &trust_root,
        )
        .unwrap();

        // 2. Rejects cross-version replay (v1.0.0 bundle rejected for v1.1.0).
        let replay_err = verify_sigstore_bundle_with_root(
            &valid,
            payload,
            "jingyi0605/BotSeat",
            "v1.1.0",
            &trust_root,
        )
        .unwrap_err();
        assert_eq!(replay_err.code, DeployErrorCode::AssetVerificationFailed);

        // 3. Rejects untrusted bare `publicKey.rawBytes` bundle.
        let bare_pk_bundle = serde_json::to_vec(&serde_json::json!({
            "verificationMaterial": {
                "publicKey": { "rawBytes": BASE64.encode(b"fake-key") },
                "tlogEntries": [{ "logIndex": "1" }]
            },
            "messageSignature": { "signature": BASE64.encode(b"fake") }
        }))
        .unwrap();
        let err = verify_sigstore_bundle_with_root(
            &bare_pk_bundle,
            payload,
            "jingyi0605/BotSeat",
            "v1.0.0",
            &trust_root,
        )
        .unwrap_err();
        assert_eq!(err.code, DeployErrorCode::AssetVerificationFailed);
        assert_eq!(err.exit_code(), 1);

        // 4. Rejects wrong repository in SAN URI.
        assert!(
            verify_sigstore_bundle_with_root(
                &valid,
                payload,
                "evil/OtherRepo",
                "v1.0.0",
                &trust_root
            )
            .is_err()
        );

        // 5. Rejects wrong Fulcio OIDC issuer extension.
        let (wrong_iss_root, wrong_iss_bundle) = build_synthetic_sigstore_bundle(
            payload,
            "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v1.0.0",
            "https://accounts.google.com",
        );
        assert!(
            verify_sigstore_bundle_with_root(
                &wrong_iss_bundle,
                payload,
                "jingyi0605/BotSeat",
                "v1.0.0",
                &wrong_iss_root
            )
            .is_err()
        );

        // 6. Rejects self-signed untrusted leaf cert.
        let rng = SystemRandom::new();
        let leaf_doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let leaf_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, leaf_doc.as_ref(), &rng)
                .unwrap();
        let rekor_doc =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let rekor_kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, rekor_doc.as_ref(), &rng)
                .unwrap();
        let rogue_leaf = build_test_cert(
            leaf_kp.public_key().as_ref(),
            &leaf_kp,
            &TestCertOptions {
                issuer_cn: "Rogue Self-Signed",
                subject_cn: "Rogue Self-Signed",
                san_uri: Some(
                    "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v1.0.0",
                ),
                ..Default::default()
            },
        );
        let rekor_spki = der_p256_spki(rekor_kp.public_key().as_ref());
        let rogue_root = SigstoreTrustRoot {
            fulcio_cas: vec![TrustedFulcioCa {
                certs_der: trust_root.fulcio_cas[0].certs_der.clone(),
                valid_for: ValidForWindow::default(),
            }],
            rekor_keys: vec![TrustedRekorKey {
                log_id_hex: sha256_hex(&rekor_spki),
                spki_der: rekor_spki,
                valid_for: ValidForWindow::default(),
            }],
        };
        let self_signed = build_bundle_from_parts(
            payload,
            &[rogue_leaf],
            &leaf_kp,
            &rekor_kp,
            DEFAULT_INTEGRATED_TIME,
        );
        assert!(
            verify_sigstore_bundle_with_root(
                &self_signed,
                payload,
                "jingyi0605/BotSeat",
                "v1.0.0",
                &rogue_root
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
                "v1.0.0",
                &trust_root
            )
            .is_err()
        );
    }

    #[test]
    fn verifies_unified_sha256sums_bundle_and_legacy_per_asset_bundle() {
        let payload = b"botseat-daemon-binary-bytes";
        let sums = format!("{}  botseat-daemon-linux-x86_64\n", sha256_hex(payload));
        let san = "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v1.0.0";

        // Unified SHA256SUMS.sigstore.json verifies cleanly.
        let (sums_root, sums_bundle) =
            build_synthetic_sigstore_bundle(sums.as_bytes(), san, GITHUB_ACTIONS_OIDC_ISSUER);
        verify_sha256_sums(&sums, "botseat-daemon-linux-x86_64", payload).unwrap();
        verify_manifest_or_payload_sigstore_with_root(
            &sums_bundle,
            &sums,
            payload,
            "jingyi0605/BotSeat",
            "v1.0.0",
            &sums_root,
        )
        .unwrap();

        // Tampered SHA256SUMS fails even if payload matches tampered SHA256SUMS.
        let tampered_payload = b"evil-binary-bytes";
        let tampered_sums = format!(
            "{}  botseat-daemon-linux-x86_64\n",
            sha256_hex(tampered_payload)
        );
        assert!(
            verify_manifest_or_payload_sigstore_with_root(
                &sums_bundle,
                &tampered_sums,
                tampered_payload,
                "jingyi0605/BotSeat",
                "v1.0.0",
                &sums_root,
            )
            .is_err()
        );

        // Legacy per-asset .sigstore.json (signed over payload) remains compatible.
        let (asset_root, asset_bundle) =
            build_synthetic_sigstore_bundle(payload, san, GITHUB_ACTIONS_OIDC_ISSUER);
        verify_manifest_or_payload_sigstore_with_root(
            &asset_bundle,
            &sums,
            payload,
            "jingyi0605/BotSeat",
            "v1.0.0",
            &asset_root,
        )
        .unwrap();
    }
}
