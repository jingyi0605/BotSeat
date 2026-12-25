use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use futures_util::StreamExt;
use reqwest::StatusCode;
use reqwest::header::{CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;

use crate::error::{DesktopError, DesktopResult};
use botseat_sigstore::{SigstoreIdentity, SigstoreTrustRoot, verify_sigstore_bundle_with_root};

/// Compile-time optional Ed25519 verifying key (64 hex chars) for custom Ed25519 release mirrors.
/// When unset, official releases use Spec 003.1 keyless Sigstore verification against the embedded
/// Sigstore Public Good trust root and `DEFAULT_OFFICIAL_REPOSITORY`.
pub const COMPILE_TIME_RELEASE_PUBKEY_HEX: Option<&str> = option_env!("BOTSEAT_RELEASE_PUBKEY_HEX");

/// Official GitHub repository aligned with `crates/botseat-cli/src/config/manifest.rs`
/// and `.github/workflows/cli-release.yml` (Spec 003.1).
pub const DEFAULT_OFFICIAL_REPOSITORY: &str = "jingyi0605/BotSeat";

/// Official HTTPS release base URL prefix for standalone `botseat` CLI and managed engine assets,
/// aligned with `.github/workflows/cli-release.yml` GitHub Releases (`<base>/<version>/<asset>`).
pub const DEFAULT_OFFICIAL_RELEASE_BASE_URL: &str =
    "https://github.com/jingyi0605/BotSeat/releases/download";

/// Resolves the official HTTPS release base URL (allows optional HTTPS `BOTSEAT_RELEASE_BASE_URL`
/// mirror override while rejecting non-HTTPS URLs).
pub fn resolve_official_release_base_url() -> DesktopResult<String> {
    let raw = std::env::var("BOTSEAT_RELEASE_BASE_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_OFFICIAL_RELEASE_BASE_URL.to_string());
    let parsed = Url::parse(&raw).map_err(|e| {
        DesktopError::invalid_input(format!("Invalid BOTSEAT_RELEASE_BASE_URL: {e}"))
    })?;
    if parsed.scheme() != "https" {
        return Err(DesktopError::invalid_input(
            "BOTSEAT_RELEASE_BASE_URL must use HTTPS",
        ));
    }
    Ok(raw.trim_end_matches('/').to_string())
}

#[derive(Debug, Clone)]
enum VerificationMode {
    Sigstore {
        repository: String,
        trust_root: SigstoreTrustRoot,
    },
    Ed25519(VerifyingKey),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumableDownloadSpec {
    pub url: String,
    pub expected_sha256: String,
    pub signature_url: String,
    pub destination: PathBuf,
    #[serde(default)]
    pub executable: bool,
    /// Optional manifest URL (`SHA256SUMS`) + asset filename inside the manifest so signatures
    /// verify the official `SHA256SUMS` manifest directly (Spec 012 §5).
    #[serde(default)]
    pub sha256sums_url: Option<String>,
    #[serde(default)]
    pub asset_name: Option<String>,
    /// Required in Sigstore mode to pin the exact release tag (`cli-release.yml@refs/tags/<tag>`).
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadPartMeta {
    pub url: String,
    pub expected_sha256: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DownloadPhase {
    Idle,
    Probing,
    Resuming,
    Downloading,
    Verifying,
    Committing,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgress {
    pub phase: DownloadPhase,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadResult {
    pub destination: PathBuf,
    pub sha256: String,
    pub total_bytes: u64,
    pub resumed_from_bytes: u64,
}

/// Verified HTTP Range resumable downloader dedicated exclusively to standalone `botseat` CLI
/// binaries and managed engine assets (Lima / WSL2). Desktop application self-updates are handled
/// solely by `tauri-plugin-updater` (Spec 012 Req 6.2 & §6.4).
pub struct VerifiedDownloader {
    cache_dir: PathBuf,
    client: reqwest::Client,
    verification: VerificationMode,
}

impl VerifiedDownloader {
    /// Creates a production downloader aligned with Spec 003.1 `.github/workflows/cli-release.yml`:
    /// - If `BOTSEAT_RELEASE_PUBKEY_HEX` is explicitly injected at compile time, uses Ed25519;
    /// - Otherwise verifies keyless Sigstore `.sigstore.json` bundles against the embedded
    ///   Sigstore Public Good trust root and `DEFAULT_OFFICIAL_REPOSITORY` (`jingyi0605/BotSeat`).
    pub fn for_official_releases(cache_dir: PathBuf) -> DesktopResult<Self> {
        if let Some(hex_key) = COMPILE_TIME_RELEASE_PUBKEY_HEX
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Self::with_pinned_key(cache_dir, hex_key);
        }
        let trust_root = SigstoreTrustRoot::embedded_public_good()
            .map_err(|e| DesktopError::new("ASSET_VERIFICATION_FAILED", e.0))?;
        Self::with_sigstore(
            cache_dir,
            DEFAULT_OFFICIAL_REPOSITORY.to_string(),
            trust_root,
        )
    }

    /// Creates a Sigstore-verified downloader pinned to `repository` and `trust_root`.
    pub fn with_sigstore(
        cache_dir: PathBuf,
        repository: String,
        trust_root: SigstoreTrustRoot,
    ) -> DesktopResult<Self> {
        let client = build_download_client()?;
        Ok(Self {
            cache_dir,
            client,
            verification: VerificationMode::Sigstore {
                repository,
                trust_root,
            },
        })
    }

    /// Creates a production downloader pinned strictly to the compile-time release Ed25519 key.
    /// Fails closed if `BOTSEAT_RELEASE_PUBKEY_HEX` was not injected at build time.
    pub fn from_compile_time_key(cache_dir: PathBuf) -> DesktopResult<Self> {
        let hex_key = COMPILE_TIME_RELEASE_PUBKEY_HEX
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DesktopError::new(
                    "ASSET_VERIFICATION_FAILED",
                    "Official release verifying key (BOTSEAT_RELEASE_PUBKEY_HEX) is not configured in this build",
                )
            })?;
        Self::with_pinned_key(cache_dir, hex_key)
    }

    pub fn with_pinned_key(cache_dir: PathBuf, pubkey_hex: &str) -> DesktopResult<Self> {
        let verifying_key = parse_verifying_key(pubkey_hex)?;
        let client = build_download_client()?;
        Ok(Self {
            cache_dir,
            client,
            verification: VerificationMode::Ed25519(verifying_key),
        })
    }

    fn signature_filename(&self) -> &'static str {
        match self.verification {
            VerificationMode::Sigstore { .. } => "SHA256SUMS.sigstore.json",
            VerificationMode::Ed25519(_) => "SHA256SUMS.sig",
        }
    }

    fn verify_payload_signature(
        &self,
        payload: &[u8],
        sig_bytes: &[u8],
        expected_version: Option<&str>,
    ) -> DesktopResult<()> {
        match &self.verification {
            VerificationMode::Sigstore {
                repository,
                trust_root,
            } => {
                let version = expected_version
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| {
                        DesktopError::new(
                            "ASSET_VERIFICATION_FAILED",
                            "Sigstore verification requires an explicit release version to prevent cross-version replay",
                        )
                    })?;
                let identity = SigstoreIdentity::cli_release(repository, version)
                    .map_err(|e| DesktopError::new("ASSET_VERIFICATION_FAILED", e.0))?;
                verify_sigstore_bundle_with_root(sig_bytes, payload, &identity, trust_root)
                    .map_err(|e| DesktopError::new("ASSET_VERIFICATION_FAILED", e.0))
            }
            VerificationMode::Ed25519(verifying_key) => {
                verify_ed25519_signature(verifying_key, payload, sig_bytes)
            }
        }
    }

    fn validate_download_url(raw: &str) -> DesktopResult<Url> {
        let parsed = Url::parse(raw)
            .map_err(|e| DesktopError::invalid_input(format!("Invalid download URL: {e}")))?;
        match parsed.scheme() {
            "https" => Ok(parsed),
            #[cfg(test)]
            "http" => {
                let host = parsed.host_str().unwrap_or("");
                if host == "127.0.0.1" || host == "localhost" || host == "::1" {
                    Ok(parsed)
                } else {
                    Err(DesktopError::invalid_input(
                        "Only HTTPS URLs are permitted for verified downloads",
                    ))
                }
            }
            _ => Err(DesktopError::invalid_input(
                "Only HTTPS URLs are permitted for verified downloads",
            )),
        }
    }

    fn validate_sha256_hex(hex_str: &str) -> DesktopResult<String> {
        let lower = hex_str.trim().to_ascii_lowercase();
        if lower.len() != 64 || !lower.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(DesktopError::invalid_input(
                "expected_sha256 must be 64 lowercase hex characters",
            ));
        }
        Ok(lower)
    }

    fn part_paths(&self, url: &str, destination: &Path) -> (PathBuf, PathBuf) {
        let mut hasher = Sha256::new();
        hasher.update(url.as_bytes());
        let prefix = &hex::encode(hasher.finalize())[..16];
        let safe_name: String = destination
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("asset.bin")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let part = self
            .cache_dir
            .join("downloads")
            .join(format!("{prefix}-{safe_name}.part"));
        let meta = self
            .cache_dir
            .join("downloads")
            .join(format!("{prefix}-{safe_name}.part.meta.json"));
        (part, meta)
    }

    fn cleanup_part(part: &Path, meta: &Path) {
        let _ = fs::remove_file(part);
        let _ = fs::remove_file(meta);
    }

    /// Host-controlled release download flow (Spec 012 §5):
    /// 1. Fetches official `SHA256SUMS` + `SHA256SUMS.sig` from `release_base_url/<version>/`.
    /// 2. Verifies Ed25519 signature over the exact `SHA256SUMS` manifest bytes using the pinned key.
    /// 3. Extracts expected SHA-256 digest for `asset_name` from the signed manifest.
    /// 4. Resumable-downloads the asset via `Range`/`If-Range`, checks streaming SHA-256, and atomically commits.
    pub async fn download_signed_release_asset<F>(
        &self,
        release_base_url: &str,
        version: &str,
        asset_name: &str,
        destination: PathBuf,
        executable: bool,
        on_progress: F,
    ) -> DesktopResult<DownloadResult>
    where
        F: FnMut(DownloadProgress),
    {
        let release_tag = normalize_release_tag(version)?;
        validate_safe_release_token(asset_name, "asset_name")?;

        let base = release_base_url.trim_end_matches('/');
        let sig_file = self.signature_filename();
        let sums_url = format!("{base}/{release_tag}/SHA256SUMS");
        let sig_url = format!("{base}/{release_tag}/{sig_file}");
        let asset_url = format!("{base}/{release_tag}/{asset_name}");

        let sums_parsed = Self::validate_download_url(&sums_url)?;
        let sig_parsed = Self::validate_download_url(&sig_url)?;

        let sums_bytes = self
            .fetch_verification_material(&sums_parsed, "SHA256SUMS")
            .await?;
        let sig_bytes = self
            .fetch_verification_material(&sig_parsed, sig_file)
            .await?;
        self.verify_payload_signature(&sums_bytes, &sig_bytes, Some(&release_tag))?;

        let sums_text = std::str::from_utf8(&sums_bytes).map_err(|_| {
            DesktopError::new(
                "ASSET_VERIFICATION_FAILED",
                "SHA256SUMS manifest is not valid UTF-8",
            )
        })?;
        let expected_sha = parse_sha256sums_entry(sums_text, asset_name).ok_or_else(|| {
            DesktopError::new(
                "ASSET_VERIFICATION_FAILED",
                format!("Asset '{asset_name}' not found in signed SHA256SUMS manifest"),
            )
        })?;

        let spec = ResumableDownloadSpec {
            url: asset_url,
            expected_sha256: expected_sha,
            signature_url: sig_url,
            destination,
            executable,
            sha256sums_url: Some(sums_url),
            asset_name: Some(asset_name.to_string()),
            version: Some(release_tag),
        };
        self.download_verified_with_manifest(
            &spec,
            Some(&sums_bytes),
            Some(&sig_bytes),
            on_progress,
        )
        .await
    }

    /// Downloads with HTTP `Range` / `If-Range` resume, verifies streaming SHA-256 AND Ed25519
    /// signature (over `SHA256SUMS` manifest when provided, or standalone `.sig`), and atomically
    /// replaces `spec.destination` only after both checks pass.
    pub async fn download<F>(
        &self,
        spec: &ResumableDownloadSpec,
        on_progress: F,
    ) -> DesktopResult<DownloadResult>
    where
        F: FnMut(DownloadProgress),
    {
        self.download_verified_with_manifest(spec, None, None, on_progress)
            .await
    }

    async fn fetch_verification_material(&self, url: &Url, label: &str) -> DesktopResult<Vec<u8>> {
        let resp = self.client.get(url.clone()).send().await.map_err(|e| {
            DesktopError::new(
                "ASSET_VERIFICATION_FAILED",
                format!("Failed to download {label}: {e}"),
            )
        })?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND || status == StatusCode::GONE || !status.is_success() {
            return Err(DesktopError::new(
                "ASSET_VERIFICATION_FAILED",
                format!("{label} unavailable (HTTP {})", status.as_u16()),
            ));
        }
        let bytes = resp.bytes().await.map_err(|e| {
            DesktopError::new(
                "ASSET_VERIFICATION_FAILED",
                format!("Failed to read {label}: {e}"),
            )
        })?;
        if bytes.len() > 512 * 1024 {
            return Err(DesktopError::new(
                "ASSET_VERIFICATION_FAILED",
                format!("{label} exceeds 512 KiB safety bound"),
            ));
        }
        Ok(bytes.to_vec())
    }

    async fn download_verified_with_manifest<F>(
        &self,
        spec: &ResumableDownloadSpec,
        preverified_sums: Option<&[u8]>,
        preverified_sig: Option<&[u8]>,
        mut on_progress: F,
    ) -> DesktopResult<DownloadResult>
    where
        F: FnMut(DownloadProgress),
    {
        let asset_url = Self::validate_download_url(&spec.url)?;
        let sig_url = Self::validate_download_url(&spec.signature_url)?;
        let expected_sha = Self::validate_sha256_hex(&spec.expected_sha256)?;

        let downloads_dir = self.cache_dir.join("downloads");
        fs::create_dir_all(&downloads_dir).map_err(|e| {
            DesktopError::storage(format!("Failed to create downloads cache dir: {e}"))
        })?;

        let (part_path, meta_path) = self.part_paths(&spec.url, &spec.destination);

        on_progress(DownloadProgress {
            phase: DownloadPhase::Probing,
            downloaded_bytes: 0,
            total_bytes: None,
        });

        let existing_meta = read_part_meta(&meta_path);
        let existing_len = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);

        let can_resume = existing_len > 0
            && existing_meta.as_ref().is_some_and(|m| {
                m.url == spec.url && m.expected_sha256.eq_ignore_ascii_case(&expected_sha)
            });

        let mut resumed_from: u64 = 0;
        let mut req = self.client.get(asset_url.clone());

        if can_resume {
            req = req.header(RANGE, format!("bytes={existing_len}-"));
            if let Some(ref meta) = existing_meta {
                if let Some(ref etag) = meta.etag {
                    req = req.header(IF_RANGE, etag.as_str());
                } else if let Some(ref lm) = meta.last_modified {
                    req = req.header(IF_RANGE, lm.as_str());
                }
            }
            on_progress(DownloadProgress {
                phase: DownloadPhase::Resuming,
                downloaded_bytes: existing_len,
                total_bytes: existing_meta.as_ref().and_then(|m| m.total_bytes),
            });
        }

        let resp = req.send().await.map_err(|e| {
            DesktopError::new(
                "ASSET_DOWNLOAD_FAILED",
                format!("Failed to connect to download server: {e}"),
            )
        })?;

        let status = resp.status();
        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let last_modified = resp
            .headers()
            .get(LAST_MODIFIED)
            .and_then(|v| v.to_str().ok())
            .map(String::from);

        let mut skip_stream = false;
        let mut total_bytes: Option<u64> = resp.content_length();
        let mut file: Option<File> = None;

        if status == StatusCode::PARTIAL_CONTENT && can_resume {
            let content_range = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let (range_start, range_total) =
                parse_content_range(content_range).ok_or_else(|| {
                    Self::cleanup_part(&part_path, &meta_path);
                    DesktopError::new(
                        "ASSET_DOWNLOAD_FAILED",
                        format!("Malformed Content-Range header: '{content_range}'"),
                    )
                })?;
            if range_start != existing_len {
                Self::cleanup_part(&part_path, &meta_path);
                return Err(DesktopError::new(
                    "ASSET_DOWNLOAD_FAILED",
                    format!(
                        "Server resumed at offset {range_start}, expected {existing_len}; reset part"
                    ),
                ));
            }
            total_bytes = range_total.or_else(|| resp.content_length().map(|c| existing_len + c));
            resumed_from = existing_len;

            let mut f = open_part_file(&part_path, false)?;
            f.seek(SeekFrom::End(0)).map_err(|e| {
                DesktopError::storage(format!("Failed to seek .part for append: {e}"))
            })?;
            file = Some(f);
        } else if status == StatusCode::RANGE_NOT_SATISFIABLE && can_resume {
            let expected_total = existing_meta.as_ref().and_then(|m| m.total_bytes);
            if expected_total.is_some_and(|t| t == existing_len) {
                skip_stream = true;
                resumed_from = existing_len;
                total_bytes = expected_total;
            } else {
                Self::cleanup_part(&part_path, &meta_path);
                let fresh = self
                    .client
                    .get(asset_url.clone())
                    .send()
                    .await
                    .map_err(|e| {
                        DesktopError::new(
                            "ASSET_DOWNLOAD_FAILED",
                            format!("Retry download after 416 failed: {e}"),
                        )
                    })?;
                if !fresh.status().is_success() {
                    return Err(DesktopError::new(
                        "ASSET_DOWNLOAD_FAILED",
                        format!("HTTP {} after 416 retry", fresh.status().as_u16()),
                    ));
                }
                let f_etag = fresh
                    .headers()
                    .get(ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                let f_lm = fresh
                    .headers()
                    .get(LAST_MODIFIED)
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                let f_total = fresh.content_length();
                write_part_meta(
                    &meta_path,
                    &DownloadPartMeta {
                        url: spec.url.clone(),
                        expected_sha256: expected_sha.clone(),
                        etag: f_etag,
                        last_modified: f_lm,
                        total_bytes: f_total,
                    },
                )?;
                let mut f = open_part_file(&part_path, true)?;
                stream_response_to_file(fresh, &mut f, 0, f_total, &mut on_progress).await?;
                skip_stream = true;
                total_bytes = f_total;
            }
        } else if status == StatusCode::OK {
            // Fresh download (or server rejected `If-Range` because upstream changed -> reset from 0)
            resumed_from = 0;
            write_part_meta(
                &meta_path,
                &DownloadPartMeta {
                    url: spec.url.clone(),
                    expected_sha256: expected_sha.clone(),
                    etag: etag.clone(),
                    last_modified: last_modified.clone(),
                    total_bytes,
                },
            )?;
            file = Some(open_part_file(&part_path, true)?);
        } else {
            return Err(DesktopError::new(
                "ASSET_DOWNLOAD_FAILED",
                format!("Download server returned HTTP {}", status.as_u16()),
            ));
        }

        if !skip_stream {
            let meta_etag = if status == StatusCode::PARTIAL_CONTENT {
                existing_meta
                    .as_ref()
                    .and_then(|m| m.etag.clone())
                    .or(etag.clone())
            } else {
                etag.clone()
            };
            let meta_lm = if status == StatusCode::PARTIAL_CONTENT {
                existing_meta
                    .as_ref()
                    .and_then(|m| m.last_modified.clone())
                    .or(last_modified.clone())
            } else {
                last_modified.clone()
            };
            write_part_meta(
                &meta_path,
                &DownloadPartMeta {
                    url: spec.url.clone(),
                    expected_sha256: expected_sha.clone(),
                    etag: meta_etag,
                    last_modified: meta_lm,
                    total_bytes,
                },
            )?;
            let mut f = file.ok_or_else(|| DesktopError::internal("Missing open part file"))?;
            stream_response_to_file(resp, &mut f, resumed_from, total_bytes, &mut on_progress)
                .await?;
        }

        // Verification phase: full-file streaming SHA-256 + mandatory Ed25519 signature check
        on_progress(DownloadProgress {
            phase: DownloadPhase::Verifying,
            downloaded_bytes: fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0),
            total_bytes,
        });

        let (actual_sha, final_len) = compute_file_sha256(&part_path).inspect_err(|_| {
            Self::cleanup_part(&part_path, &meta_path);
        })?;

        if !bool::from(actual_sha.as_bytes().ct_eq(expected_sha.as_bytes())) {
            Self::cleanup_part(&part_path, &meta_path);
            return Err(DesktopError::new(
                "ASSET_VERIFICATION_FAILED",
                "SHA-256 checksum mismatch; corrupted .part removed",
            ));
        }

        // Verify signature: if manifest bytes were already verified, re-assert digest membership;
        // otherwise fetch `SHA256SUMS` (if configured) + signature bundle and verify.
        let expected_ver = spec.version.as_deref();
        if let (Some(sums), Some(sig)) = (preverified_sums, preverified_sig) {
            if let Err(err) = self.verify_payload_signature(sums, sig, expected_ver) {
                Self::cleanup_part(&part_path, &meta_path);
                return Err(err);
            }
        } else if let (Some(sums_url_str), Some(asset_name)) =
            (&spec.sha256sums_url, &spec.asset_name)
        {
            let sums_parsed = Self::validate_download_url(sums_url_str)?;
            let sums_bytes = match self
                .fetch_verification_material(&sums_parsed, "SHA256SUMS")
                .await
            {
                Ok(b) => b,
                Err(e) => {
                    Self::cleanup_part(&part_path, &meta_path);
                    return Err(e);
                }
            };
            let sig_bytes = match self
                .fetch_verification_material(&sig_url, self.signature_filename())
                .await
            {
                Ok(b) => b,
                Err(e) => {
                    Self::cleanup_part(&part_path, &meta_path);
                    return Err(e);
                }
            };
            if let Err(err) = self.verify_payload_signature(&sums_bytes, &sig_bytes, expected_ver) {
                Self::cleanup_part(&part_path, &meta_path);
                return Err(err);
            }
            let sums_text = std::str::from_utf8(&sums_bytes).unwrap_or("");
            let manifest_digest = parse_sha256sums_entry(sums_text, asset_name);
            let digest_matches = manifest_digest.as_deref().is_some_and(|d| {
                d.len() == actual_sha.len() && bool::from(d.as_bytes().ct_eq(actual_sha.as_bytes()))
            });
            if !digest_matches {
                Self::cleanup_part(&part_path, &meta_path);
                return Err(DesktopError::new(
                    "ASSET_VERIFICATION_FAILED",
                    "Downloaded digest does not match signed SHA256SUMS entry",
                ));
            }
        } else {
            let sig_bytes = match self
                .fetch_verification_material(&sig_url, "asset signature")
                .await
            {
                Ok(b) => b,
                Err(e) => {
                    Self::cleanup_part(&part_path, &meta_path);
                    return Err(e);
                }
            };
            match &self.verification {
                VerificationMode::Sigstore { .. } => {
                    // Standalone Cosign `.sigstore.json` bundles sign the raw asset bytes directly.
                    // Bound in-memory verification at 64 MiB; larger assets must use signed `SHA256SUMS`.
                    const MAX_STANDALONE_SIGSTORE_BYTES: u64 = 64 * 1024 * 1024;
                    if final_len > MAX_STANDALONE_SIGSTORE_BYTES {
                        Self::cleanup_part(&part_path, &meta_path);
                        return Err(DesktopError::new(
                            "ASSET_VERIFICATION_FAILED",
                            "Asset exceeds 64 MiB standalone Sigstore limit; use signed SHA256SUMS manifest",
                        ));
                    }
                    let raw_payload = match fs::read(&part_path) {
                        Ok(b) => b,
                        Err(e) => {
                            Self::cleanup_part(&part_path, &meta_path);
                            return Err(DesktopError::storage(format!(
                                "Failed reading .part for Sigstore verification: {e}"
                            )));
                        }
                    };
                    if let Err(err) =
                        self.verify_payload_signature(&raw_payload, &sig_bytes, expected_ver)
                    {
                        Self::cleanup_part(&part_path, &meta_path);
                        return Err(err);
                    }
                }
                VerificationMode::Ed25519(_) => {
                    if let Err(err) = self.verify_payload_signature(
                        actual_sha.as_bytes(),
                        &sig_bytes,
                        expected_ver,
                    ) {
                        Self::cleanup_part(&part_path, &meta_path);
                        return Err(err);
                    }
                }
            }
        }

        // Atomic commit into destination parent directory
        on_progress(DownloadProgress {
            phase: DownloadPhase::Committing,
            downloaded_bytes: final_len,
            total_bytes: Some(final_len),
        });

        commit_verified_file(&part_path, &spec.destination, spec.executable)?;
        let _ = fs::remove_file(&meta_path);

        on_progress(DownloadProgress {
            phase: DownloadPhase::Completed,
            downloaded_bytes: final_len,
            total_bytes: Some(final_len),
        });

        Ok(DownloadResult {
            destination: spec.destination.clone(),
            sha256: actual_sha,
            total_bytes: final_len,
            resumed_from_bytes: resumed_from,
        })
    }
}

pub fn validate_safe_release_token(raw: &str, field: &str) -> DesktopResult<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(DesktopError::invalid_input(format!(
            "Invalid release {field} '{raw}'"
        )));
    }
    Ok(())
}

/// Normalizes a release version token into a canonical single-`v` GitHub Release tag
/// (`"0.1.0"` -> `"v0.1.0"`, `"v0.1.0"` -> `"v0.1.0"`), matching `SigstoreIdentity::cli_release`.
pub fn normalize_release_tag(version: &str) -> DesktopResult<String> {
    validate_safe_release_token(version, "version")?;
    let bare = version.trim().trim_start_matches(['v', 'V']);
    if bare.is_empty() {
        return Err(DesktopError::invalid_input(format!(
            "Invalid release version '{version}'"
        )));
    }
    Ok(format!("v{bare}"))
}

/// Parses a standard `SHA256SUMS` manifest (`<64-hex>  <filename>`) for the given asset name.
/// Tolerates blank/comment/malformed lines and strips leading `*` and `./` prefixes.
pub fn parse_sha256sums_entry(manifest: &str, asset_name: &str) -> Option<String> {
    for raw_line in manifest.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(digest) = parts.next() else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        let name = raw_name.trim_start_matches('*').trim_start_matches("./");
        if name == asset_name && digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(digest.to_ascii_lowercase());
        }
    }
    None
}

/// Resolves the canonical platform CLI asset filename aligned with `.github/workflows/cli-release.yml`.
pub fn canonical_cli_asset_name() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "botseat-darwin-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "botseat-darwin-x86_64"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "botseat-windows-x86_64.exe"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "botseat-windows-x86_64.exe"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "botseat-linux-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "botseat-linux-aarch64"
    }
}

fn build_download_client() -> DesktopResult<reqwest::Client> {
    // Per-chunk read timeout (60s) + connect timeout (15s), NO short total-request timeout
    // so large managed engine images (Lima/WSL2 rootfs) never get truncated mid-stream.
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .user_agent("BotSeat-Desktop-VerifiedDownloader/0.2")
        .build()
        .map_err(|e| DesktopError::internal(format!("Failed to build HTTP client: {e}")))
}

async fn stream_response_to_file<F>(
    resp: reqwest::Response,
    file: &mut File,
    initial_bytes: u64,
    total_bytes: Option<u64>,
    on_progress: &mut F,
) -> DesktopResult<()>
where
    F: FnMut(DownloadProgress),
{
    let mut downloaded = initial_bytes;
    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.map_err(|e| {
            // Preserve `.part` on network interruption so subsequent retry resumes cleanly!
            let _ = file.sync_all();
            DesktopError::new(
                "ASSET_DOWNLOAD_FAILED",
                format!("Stream interrupted at {downloaded} bytes: {e}"),
            )
        })?;
        file.write_all(&chunk)
            .map_err(|e| DesktopError::storage(format!("Failed writing .part: {e}")))?;
        downloaded += chunk.len() as u64;
        on_progress(DownloadProgress {
            phase: DownloadPhase::Downloading,
            downloaded_bytes: downloaded,
            total_bytes,
        });
    }
    file.sync_all()
        .map_err(|e| DesktopError::storage(format!("Failed fsync .part: {e}")))?;
    Ok(())
}

fn open_part_file(path: &Path, truncate: bool) -> DesktopResult<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).write(true);
    if truncate {
        opts.truncate(true);
    } else {
        opts.append(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
        .map_err(|e| DesktopError::storage(format!("Failed opening .part file: {e}")))
}

fn read_part_meta(path: &Path) -> Option<DownloadPartMeta> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<DownloadPartMeta>(&s).ok())
}

fn write_part_meta(path: &Path, meta: &DownloadPartMeta) -> DesktopResult<()> {
    let json = serde_json::to_vec_pretty(meta)
        .map_err(|e| DesktopError::storage(format!("Failed serializing part meta: {e}")))?;
    let tmp = path.with_extension("json.next");
    {
        let mut opts = OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .map_err(|e| DesktopError::storage(format!("Failed opening part meta tmp: {e}")))?;
        f.write_all(&json)
            .map_err(|e| DesktopError::storage(format!("Failed writing part meta tmp: {e}")))?;
        f.sync_all()
            .map_err(|e| DesktopError::storage(format!("Failed fsync part meta tmp: {e}")))?;
    }
    fs::rename(&tmp, path)
        .map_err(|e| DesktopError::storage(format!("Failed renaming part meta: {e}")))?;
    Ok(())
}

fn parse_content_range(header: &str) -> Option<(u64, Option<u64>)> {
    let rest = header.trim().strip_prefix("bytes ")?;
    let (range_part, total_part) = rest.split_once('/')?;
    let (start_s, _end_s) = range_part.split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    let total = if total_part.trim() == "*" {
        None
    } else {
        total_part.trim().parse::<u64>().ok()
    };
    Some((start, total))
}

fn compute_file_sha256(path: &Path) -> DesktopResult<(String, u64)> {
    let mut f = File::open(path)
        .map_err(|e| DesktopError::storage(format!("Failed reading .part: {e}")))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| DesktopError::storage(format!("Failed hashing .part: {e}")))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex::encode(hasher.finalize()), total))
}

fn parse_verifying_key(pubkey_hex: &str) -> DesktopResult<VerifyingKey> {
    let raw = hex::decode(pubkey_hex.trim()).map_err(|_| {
        DesktopError::new(
            "ASSET_VERIFICATION_FAILED",
            "Invalid Ed25519 verifying key hex",
        )
    })?;
    let key_arr: [u8; 32] = raw.try_into().map_err(|_| {
        DesktopError::new(
            "ASSET_VERIFICATION_FAILED",
            "Ed25519 verifying key must be 32 bytes",
        )
    })?;
    VerifyingKey::from_bytes(&key_arr).map_err(|_| {
        DesktopError::new(
            "ASSET_VERIFICATION_FAILED",
            "Malformed Ed25519 verifying key",
        )
    })
}

fn decode_signature_bytes(raw: &[u8]) -> DesktopResult<Signature> {
    if raw.len() == 64 {
        let arr: [u8; 64] = raw
            .try_into()
            .map_err(|_| DesktopError::new("ASSET_VERIFICATION_FAILED", "Invalid signature"))?;
        return Ok(Signature::from_bytes(&arr));
    }
    let text = std::str::from_utf8(raw).unwrap_or("").trim();
    if let Ok(decoded) = hex::decode(text) {
        if decoded.len() == 64 {
            let arr: [u8; 64] = decoded.try_into().map_err(|_| {
                DesktopError::new("ASSET_VERIFICATION_FAILED", "Invalid hex signature")
            })?;
            return Ok(Signature::from_bytes(&arr));
        }
    }
    use base64::Engine as _;
    if let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(text) {
        if decoded.len() == 64 {
            let arr: [u8; 64] = decoded.try_into().map_err(|_| {
                DesktopError::new("ASSET_VERIFICATION_FAILED", "Invalid base64 signature")
            })?;
            return Ok(Signature::from_bytes(&arr));
        }
    }
    Err(DesktopError::new(
        "ASSET_VERIFICATION_FAILED",
        "Unrecognized Ed25519 signature encoding",
    ))
}

fn verify_ed25519_signature(
    verifying_key: &VerifyingKey,
    message: &[u8],
    raw_sig: &[u8],
) -> DesktopResult<()> {
    let sig = decode_signature_bytes(raw_sig)?;
    verifying_key.verify(message, &sig).map_err(|_| {
        DesktopError::new(
            "ASSET_VERIFICATION_FAILED",
            "Ed25519 signature verification failed; asset rejected",
        )
    })
}

fn commit_verified_file(
    part_path: &Path,
    destination: &Path,
    executable: bool,
) -> DesktopResult<()> {
    let parent = destination
        .parent()
        .ok_or_else(|| DesktopError::invalid_input("Destination path missing parent directory"))?;
    fs::create_dir_all(parent)
        .map_err(|e| DesktopError::storage(format!("Failed creating dest parent dir: {e}")))?;

    let staging_in_dest_dir = parent.join(format!(
        ".{}.verified.tmp",
        destination
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("asset")
    ));

    if fs::rename(part_path, &staging_in_dest_dir).is_err() {
        fs::copy(part_path, &staging_in_dest_dir)
            .map_err(|e| DesktopError::storage(format!("Failed copying verified asset: {e}")))?;
        let _ = fs::remove_file(part_path);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if executable { 0o755 } else { 0o600 };
        fs::set_permissions(&staging_in_dest_dir, fs::Permissions::from_mode(mode))
            .map_err(|e| DesktopError::storage(format!("Failed setting asset permissions: {e}")))?;
    }
    #[cfg(not(unix))]
    let _ = executable;

    if let Ok(f) = File::open(&staging_in_dest_dir) {
        let _ = f.sync_all();
    }

    fs::rename(&staging_in_dest_dir, destination)
        .map_err(|e| DesktopError::storage(format!("Failed atomic commit rename: {e}")))?;

    #[cfg(unix)]
    if let Ok(dir_file) = File::open(parent) {
        let _ = dir_file.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use rand::RngCore;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn compile_time_key_fails_closed_when_not_injected() {
        if COMPILE_TIME_RELEASE_PUBKEY_HEX.is_none() {
            let dir = tempdir().unwrap();
            let err = VerifiedDownloader::from_compile_time_key(dir.path().to_path_buf())
                .err()
                .expect("must fail closed without release key");
            assert_eq!(err.code, "ASSET_VERIFICATION_FAILED");
        }
    }

    #[tokio::test]
    async fn verifies_signed_sha256sums_resumes_after_disconnect_and_blocks_tampering() {
        let mut seed = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut seed);
        let signing_key = SigningKey::from_bytes(&seed);
        let pubkey_hex = hex::encode(signing_key.verifying_key().to_bytes());

        let payload: Vec<u8> = (0..(128 * 1024)).map(|i| (i % 251) as u8).collect();
        let mut hasher = Sha256::new();
        hasher.update(&payload);
        let payload_sha = hex::encode(hasher.finalize());

        let sums_manifest = format!("{payload_sha}  botseat-test-bin\n");
        let sums_sig_hex = hex::encode(signing_key.sign(sums_manifest.as_bytes()).to_bytes());
        let bad_sig_hex = hex::encode([0x42u8; 64]);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_srv = attempts.clone();
        let payload_srv = payload.clone();
        let sums_srv = sums_manifest.clone();
        let sig_srv = sums_sig_hex.clone();
        let bad_sig_srv = bad_sig_hex.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let attempts_c = attempts_srv.clone();
                let data = payload_srv.clone();
                let sums = sums_srv.clone();
                let sig = sig_srv.clone();
                let bad_sig = bad_sig_srv.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("");

                    let range_start = req.lines().find_map(|l| {
                        let lower = l.to_ascii_lowercase();
                        if lower.starts_with("range: bytes=") {
                            l.split('=')
                                .nth(1)?
                                .split('-')
                                .next()?
                                .trim()
                                .parse::<usize>()
                                .ok()
                        } else {
                            None
                        }
                    });
                    let if_range = req.lines().find_map(|l| {
                        if l.to_ascii_lowercase().starts_with("if-range:") {
                            Some(l.split_once(':')?.1.trim().to_string())
                        } else {
                            None
                        }
                    });

                    match path {
                        "/v1.0.0/SHA256SUMS" => {
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sums.len(),
                                sums
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                        "/v1.0.0/SHA256SUMS.sig" => {
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sig.len(),
                                sig
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                        "/v1.0.0-badsig/SHA256SUMS" => {
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sums.len(),
                                sums
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                        "/v1.0.0-badsig/SHA256SUMS.sig" => {
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                bad_sig.len(),
                                bad_sig
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                        "/v1.0.0-404/SHA256SUMS" | "/v1.0.0-404/SHA256SUMS.sig" => {
                            let _ = sock
                                .write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                        }
                        "/v1.0.0/botseat-test-bin" => {
                            let n_call = attempts_c.fetch_add(1, Ordering::SeqCst);
                            if n_call == 0 {
                                // Simulate mid-stream disconnect after 32 KiB
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nETag: \"v1-etag\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    data.len()
                                );
                                let _ = sock.write_all(hdr.as_bytes()).await;
                                let _ = sock.write_all(&data[..32 * 1024]).await;
                            } else if let Some(start) = range_start {
                                if if_range.as_deref() == Some("\"v1-etag\"") {
                                    let slice = &data[start..];
                                    let hdr = format!(
                                        "HTTP/1.1 206 Partial Content\r\nETag: \"v1-etag\"\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                        start,
                                        data.len() - 1,
                                        data.len(),
                                        slice.len()
                                    );
                                    let _ = sock.write_all(hdr.as_bytes()).await;
                                    let _ = sock.write_all(slice).await;
                                } else {
                                    let hdr = format!(
                                        "HTTP/1.1 200 OK\r\nETag: \"v2-etag\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                        data.len()
                                    );
                                    let _ = sock.write_all(hdr.as_bytes()).await;
                                    let _ = sock.write_all(&data).await;
                                }
                            } else {
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nETag: \"v1-etag\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    data.len()
                                );
                                let _ = sock.write_all(hdr.as_bytes()).await;
                                let _ = sock.write_all(&data).await;
                            }
                        }
                        _ => {
                            let _ = sock
                                .write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                )
                                .await;
                        }
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let dir = tempdir().unwrap();
        let downloader =
            VerifiedDownloader::with_pinned_key(dir.path().to_path_buf(), &pubkey_hex).unwrap();
        let base_url = format!("http://127.0.0.1:{port}");
        let dest = dir.path().join("bin").join("botseat");

        // 1) First attempt disconnects at 32 KiB, preserving .part
        let err1 = downloader
            .download_signed_release_asset(
                &base_url,
                "v1.0.0",
                "botseat-test-bin",
                dest.clone(),
                true,
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err1.code, "ASSET_DOWNLOAD_FAILED");
        assert!(!dest.exists());

        // 2) Second attempt resumes via HTTP 206 + verifies signed SHA256SUMS + commits atomically
        let ok = downloader
            .download_signed_release_asset(
                &base_url,
                "v1.0.0",
                "botseat-test-bin",
                dest.clone(),
                true,
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(ok.resumed_from_bytes, 32 * 1024);
        assert_eq!(ok.sha256, payload_sha);
        assert_eq!(fs::read(&dest).unwrap(), payload);

        // 3) Forged SHA256SUMS.sig MUST be rejected with ASSET_VERIFICATION_FAILED
        let err_sig = downloader
            .download_signed_release_asset(
                &base_url,
                "v1.0.0-badsig",
                "botseat-test-bin",
                dir.path().join("bin").join("bad"),
                true,
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err_sig.code, "ASSET_VERIFICATION_FAILED");

        // 4) 404 verification manifest MUST be rejected immediately
        let err_404 = downloader
            .download_signed_release_asset(
                &base_url,
                "v1.0.0-404",
                "botseat-test-bin",
                dir.path().join("bin").join("missing"),
                true,
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err_404.code, "ASSET_VERIFICATION_FAILED");
    }

    #[tokio::test]
    async fn verifies_spec003_1_sigstore_bundle_resumes_206_handles_if_range_mismatch_and_blocks_bad_sha()
     {
        use botseat_sigstore::GITHUB_ACTIONS_OIDC_ISSUER;
        use botseat_sigstore::test_support::build_synthetic_sigstore_bundle;

        let payload: Vec<u8> = (0..(96 * 1024)).map(|i| ((i * 7) % 253) as u8).collect();
        let mut hasher = Sha256::new();
        hasher.update(&payload);
        let payload_sha = hex::encode(hasher.finalize());

        let asset_name = canonical_cli_asset_name();
        let sums_manifest = format!("{payload_sha}  {asset_name}\n");
        let (trust_root, valid_bundle) = build_synthetic_sigstore_bundle(
            sums_manifest.as_bytes(),
            "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v0.1.0",
            GITHUB_ACTIONS_OIDC_ISSUER,
        );
        let (ifrange_root, ifrange_bundle) = build_synthetic_sigstore_bundle(
            sums_manifest.as_bytes(),
            "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v0.1.0-ifrange",
            GITHUB_ACTIONS_OIDC_ISSUER,
        );
        let (nonrelease_root, nonrelease_bundle) = build_synthetic_sigstore_bundle(
            sums_manifest.as_bytes(),
            "https://github.com/jingyi0605/BotSeat/.github/workflows/ci.yml@refs/tags/v0.1.0",
            GITHUB_ACTIONS_OIDC_ISSUER,
        );
        let (_other_root, wrong_repo_bundle) = build_synthetic_sigstore_bundle(
            sums_manifest.as_bytes(),
            "https://github.com/evil/NotBotSeat/.github/workflows/cli-release.yml@refs/tags/v0.1.0-wrongrepo",
            GITHUB_ACTIONS_OIDC_ISSUER,
        );
        let bad_sums_manifest = format!("{}  {asset_name}\n", "0".repeat(64));
        let (bad_sha_root, bad_sha_bundle) = build_synthetic_sigstore_bundle(
            bad_sums_manifest.as_bytes(),
            "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v0.1.0-badsha",
            GITHUB_ACTIONS_OIDC_ISSUER,
        );
        let (standalone_root, standalone_raw_bundle) = build_synthetic_sigstore_bundle(
            &payload,
            "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v0.1.0",
            GITHUB_ACTIONS_OIDC_ISSUER,
        );
        let (standalone_hex_root, standalone_hex_bundle) = build_synthetic_sigstore_bundle(
            payload_sha.as_bytes(),
            "https://github.com/jingyi0605/BotSeat/.github/workflows/cli-release.yml@refs/tags/v0.1.0",
            GITHUB_ACTIONS_OIDC_ISSUER,
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let attempts = Arc::new(AtomicUsize::new(0));
        let if_range_calls = Arc::new(AtomicUsize::new(0));
        let attempts_srv = attempts.clone();
        let if_range_srv = if_range_calls.clone();
        let payload_srv = payload.clone();
        let sums_srv = sums_manifest.clone();
        let bad_sums_srv = bad_sums_manifest.clone();
        let valid_bundle_srv = valid_bundle.clone();
        let ifrange_bundle_srv = ifrange_bundle.clone();
        let nonrelease_bundle_srv = nonrelease_bundle.clone();
        let wrong_repo_srv = wrong_repo_bundle.clone();
        let bad_sha_bundle_srv = bad_sha_bundle.clone();
        let standalone_raw_srv = standalone_raw_bundle.clone();
        let standalone_hex_srv = standalone_hex_bundle.clone();
        let asset_path_v1 = format!("/v0.1.0/{asset_name}");
        let asset_path_ifrange = format!("/v0.1.0-ifrange/{asset_name}");
        let asset_path_badsha = format!("/v0.1.0-badsha/{asset_name}");

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let attempts_c = attempts_srv.clone();
                let if_range_c = if_range_srv.clone();
                let data = payload_srv.clone();
                let sums = sums_srv.clone();
                let bad_sums = bad_sums_srv.clone();
                let v_bundle = valid_bundle_srv.clone();
                let ir_bundle = ifrange_bundle_srv.clone();
                let nr_bundle = nonrelease_bundle_srv.clone();
                let w_bundle = wrong_repo_srv.clone();
                let bs_bundle = bad_sha_bundle_srv.clone();
                let sr_bundle = standalone_raw_srv.clone();
                let sh_bundle = standalone_hex_srv.clone();
                let p_v1 = asset_path_v1.clone();
                let p_ir = asset_path_ifrange.clone();
                let p_bs = asset_path_badsha.clone();

                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or("");
                    let path = first.split_whitespace().nth(1).unwrap_or("");
                    let range_start = req.lines().find_map(|l| {
                        if l.to_ascii_lowercase().starts_with("range: bytes=") {
                            l.split('=')
                                .nth(1)?
                                .split('-')
                                .next()?
                                .trim()
                                .parse::<usize>()
                                .ok()
                        } else {
                            None
                        }
                    });
                    let if_range = req.lines().find_map(|l| {
                        if l.to_ascii_lowercase().starts_with("if-range:") {
                            Some(l.split_once(':')?.1.trim().to_string())
                        } else {
                            None
                        }
                    });

                    if path == "/v0.1.0/SHA256SUMS"
                        || path == "/v0.2.0/SHA256SUMS"
                        || path == "/v0.1.0-ifrange/SHA256SUMS"
                        || path == "/v0.1.0-wrongrepo/SHA256SUMS"
                        || path == "/v0.1.0-nonrelease/SHA256SUMS"
                    {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            sums.len(),
                            sums
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if path == "/v0.1.0/SHA256SUMS.sigstore.json"
                        || path == "/v0.2.0/SHA256SUMS.sigstore.json"
                    {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            v_bundle.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&v_bundle).await;
                    } else if path == "/v0.1.0-ifrange/SHA256SUMS.sigstore.json" {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            ir_bundle.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&ir_bundle).await;
                    } else if path == "/v0.1.0-nonrelease/SHA256SUMS.sigstore.json" {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            nr_bundle.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&nr_bundle).await;
                    } else if path == "/v0.1.0-wrongrepo/SHA256SUMS.sigstore.json" {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            w_bundle.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&w_bundle).await;
                    } else if path == "/v0.1.0-badsha/SHA256SUMS" {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            bad_sums.len(),
                            bad_sums
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    } else if path == "/v0.1.0-badsha/SHA256SUMS.sigstore.json" {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bs_bundle.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&bs_bundle).await;
                    } else if path == "/standalone/asset.bin" {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&data).await;
                    } else if path == "/standalone/asset.raw.sigstore.json" {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            sr_bundle.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&sr_bundle).await;
                    } else if path == "/standalone/asset.hex.sigstore.json" {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            sh_bundle.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&sh_bundle).await;
                    } else if path == p_v1 {
                        let c = attempts_c.fetch_add(1, Ordering::SeqCst);
                        if c == 0 {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nETag: \"sig-etag-1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                data.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(&data[..16 * 1024]).await;
                        } else if let Some(start) = range_start
                            && if_range.as_deref() == Some("\"sig-etag-1\"")
                        {
                            let slice = &data[start..];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nETag: \"sig-etag-1\"\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                start,
                                data.len() - 1,
                                data.len(),
                                slice.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(slice).await;
                        } else {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nETag: \"sig-etag-1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                data.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(&data).await;
                        }
                    } else if path == p_ir {
                        let c = if_range_c.fetch_add(1, Ordering::SeqCst);
                        if c == 0 {
                            // First attempt drops after 8 KiB with stale ETag
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nETag: \"old-etag\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                data.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(&data[..8 * 1024]).await;
                        } else {
                            // Server sees If-Range mismatch -> returns full 200 OK with new ETag
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nETag: \"new-etag\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                data.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(&data).await;
                        }
                    } else if path == p_bs {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&data).await;
                    } else {
                        let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let dir = tempdir().unwrap();
        let base_url = format!("http://127.0.0.1:{port}");
        let downloader = VerifiedDownloader::with_sigstore(
            dir.path().to_path_buf(),
            DEFAULT_OFFICIAL_REPOSITORY.to_string(),
            trust_root,
        )
        .unwrap();

        // 1) Mid-stream disconnect preserves .part, then 206 resumes and commits via Sigstore
        let dest = dir.path().join("bin").join("botseat");
        let e1 = downloader
            .download_signed_release_asset(
                &base_url,
                "v0.1.0",
                asset_name,
                dest.clone(),
                true,
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(e1.code, "ASSET_DOWNLOAD_FAILED");
        let ok = downloader
            .download_signed_release_asset(
                &base_url,
                "v0.1.0",
                asset_name,
                dest.clone(),
                true,
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(ok.resumed_from_bytes, 16 * 1024);
        assert_eq!(ok.sha256, payload_sha);
        assert_eq!(fs::read(&dest).unwrap(), payload);

        // 1b) Cross-version replay: valid v0.1.0 bundle served at /v0.2.0 MUST be rejected!
        let dest_replay = dir.path().join("bin").join("botseat-v020");
        let err_replay = downloader
            .download_signed_release_asset(
                &base_url,
                "v0.2.0",
                asset_name,
                dest_replay.clone(),
                true,
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err_replay.code, "ASSET_VERIFICATION_FAILED");
        assert!(!dest_replay.exists());

        // 1c) Non-release workflow identity (ci.yml) MUST be rejected!
        let downloader_nonrelease = VerifiedDownloader::with_sigstore(
            dir.path().to_path_buf(),
            DEFAULT_OFFICIAL_REPOSITORY.to_string(),
            nonrelease_root,
        )
        .unwrap();
        let err_nr = downloader_nonrelease
            .download_signed_release_asset(
                &base_url,
                "v0.1.0-nonrelease",
                asset_name,
                dir.path().join("bin").join("botseat-nr"),
                true,
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err_nr.code, "ASSET_VERIFICATION_FAILED");

        // 2) If-Range mismatch returns 200 OK -> resets from 0 and succeeds cleanly
        let downloader_ifrange = VerifiedDownloader::with_sigstore(
            dir.path().to_path_buf(),
            DEFAULT_OFFICIAL_REPOSITORY.to_string(),
            ifrange_root,
        )
        .unwrap();
        let dest_ir = dir.path().join("bin").join("botseat-ir");
        let _ = downloader_ifrange
            .download_signed_release_asset(
                &base_url,
                "v0.1.0-ifrange",
                asset_name,
                dest_ir.clone(),
                true,
                |_| {},
            )
            .await
            .unwrap_err();
        let ok_ir = downloader_ifrange
            .download_signed_release_asset(
                &base_url,
                "v0.1.0-ifrange",
                asset_name,
                dest_ir.clone(),
                true,
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(ok_ir.resumed_from_bytes, 0);
        assert_eq!(fs::read(&dest_ir).unwrap(), payload);

        // 3) Wrong repository SAN / untrusted Sigstore bundle rejected before commit
        let dest_bad = dir.path().join("bin").join("botseat-wrongrepo");
        let err_repo = downloader
            .download_signed_release_asset(
                &base_url,
                "v0.1.0-wrongrepo",
                asset_name,
                dest_bad.clone(),
                true,
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err_repo.code, "ASSET_VERIFICATION_FAILED");
        assert!(!dest_bad.exists());

        // 4) SHA-256 mismatch against signed manifest removes .part and leaves destination untouched
        let downloader_bad_sha = VerifiedDownloader::with_sigstore(
            dir.path().to_path_buf(),
            DEFAULT_OFFICIAL_REPOSITORY.to_string(),
            bad_sha_root,
        )
        .unwrap();
        let dest_sha = dir.path().join("bin").join("botseat-badsha");
        let err_sha = downloader_bad_sha
            .download_signed_release_asset(
                &base_url,
                "v0.1.0-badsha",
                asset_name,
                dest_sha.clone(),
                true,
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err_sha.code, "ASSET_VERIFICATION_FAILED");
        assert!(!dest_sha.exists());

        // 5) Standalone Sigstore path verifies over raw payload bytes (NOT hex digest string!)
        let downloader_standalone = VerifiedDownloader::with_sigstore(
            dir.path().to_path_buf(),
            DEFAULT_OFFICIAL_REPOSITORY.to_string(),
            standalone_root,
        )
        .unwrap();
        let standalone_dest = dir.path().join("bin").join("standalone-raw");
        let standalone_ok = downloader_standalone
            .download(
                &ResumableDownloadSpec {
                    url: format!("{base_url}/standalone/asset.bin"),
                    expected_sha256: payload_sha.clone(),
                    signature_url: format!("{base_url}/standalone/asset.raw.sigstore.json"),
                    destination: standalone_dest.clone(),
                    executable: false,
                    sha256sums_url: None,
                    asset_name: None,
                    version: Some("v0.1.0".to_string()),
                },
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(standalone_ok.sha256, payload_sha);
        assert_eq!(fs::read(&standalone_dest).unwrap(), payload);

        let downloader_standalone_hex = VerifiedDownloader::with_sigstore(
            dir.path().to_path_buf(),
            DEFAULT_OFFICIAL_REPOSITORY.to_string(),
            standalone_hex_root,
        )
        .unwrap();
        let err_hex = downloader_standalone_hex
            .download(
                &ResumableDownloadSpec {
                    url: format!("{base_url}/standalone/asset.bin"),
                    expected_sha256: payload_sha.clone(),
                    signature_url: format!("{base_url}/standalone/asset.hex.sigstore.json"),
                    destination: dir.path().join("bin").join("standalone-hex"),
                    executable: false,
                    sha256sums_url: None,
                    asset_name: None,
                    version: Some("v0.1.0".to_string()),
                },
                |_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(err_hex.code, "ASSET_VERIFICATION_FAILED");

        // 6) Bare "0.1.0" normalizes to the exact same `/v0.1.0/` tag URL and Sigstore identity
        let dest_bare = dir.path().join("bin").join("botseat-bare-version");
        let ok_bare = downloader
            .download_signed_release_asset(
                &base_url,
                "0.1.0",
                asset_name,
                dest_bare.clone(),
                true,
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(ok_bare.sha256, payload_sha);
        assert_eq!(fs::read(&dest_bare).unwrap(), payload);

        // 7) Official release downloader initializes cleanly from embedded Sigstore Public Good root
        assert!(VerifiedDownloader::for_official_releases(dir.path().to_path_buf()).is_ok());
    }

    #[test]
    fn normalize_release_tag_normalizes_bare_and_prefixed_versions() {
        assert_eq!(normalize_release_tag("0.1.0").unwrap(), "v0.1.0");
        assert_eq!(normalize_release_tag("v0.1.0").unwrap(), "v0.1.0");
        assert_eq!(normalize_release_tag("vv0.1.0").unwrap(), "v0.1.0");
        assert!(normalize_release_tag("v").is_err());
        assert!(normalize_release_tag("../v0.1.0").is_err());
    }

    #[test]
    fn parse_sha256sums_entry_skips_malformed_lines_and_strips_dot_slash() {
        let sha = "a".repeat(64);
        let manifest = format!(
            "# comment\n\nmalformed_single_token\nnot-a-hex-digest  other-file\n{sha}  *./botseat-darwin-arm64\n"
        );
        assert_eq!(
            parse_sha256sums_entry(&manifest, "botseat-darwin-arm64").as_deref(),
            Some(sha.as_str())
        );
        assert!(parse_sha256sums_entry(&manifest, "missing").is_none());
    }
}
