//! Resumable, bounded, verified downloader for managed container engine assets
//! (macOS Lima runtime + Ubuntu cloud image, Windows x64 WSL2 rootfs).
//!
//! Guarantees:
//! - Supports HTTP `Range: bytes=<offset>-` resume (`206 Partial Content` with strict `Content-Range`
//!   validation, `200 OK` restart, `416 Range Not Satisfiable` single clean reset, and `file://` URLs).
//! - Streams chunks to `<dest>.part` (mode `0600`) with per-chunk stall timeout (60s), connect/header
//!   timeout (15s), bounded maximum file size, and exponential backoff retries on transient errors.
//! - Reuses cached verified files already on disk.
//! - Always verifies `SHA256SUMS` (streaming hash) and `.sigstore.json` (unless explicitly opted out
//!   via `allow_unsigned`) before atomically renaming `.part` to the final destination; removes `.part`
//!   immediately on verification failure.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, RANGE};
use reqwest::{Client, StatusCode};
use sha2::{Digest, Sha256};

use crate::config::atomic::ensure_dir_0700;
use crate::config::manifest::DEFAULT_REPOSITORY;
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::release::verify::verify_sigstore_bundle;

pub const DEFAULT_STALL_TIMEOUT: Duration = Duration::from_secs(60);
pub const DEFAULT_HEADER_TIMEOUT: Duration = Duration::from_secs(15);
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
pub const DEFAULT_RETRY_BACKOFF: Duration = Duration::from_millis(500);
pub const DEFAULT_MAX_ENGINE_ASSET_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB
const METADATA_LIMIT_BYTES: u64 = 1024 * 1024; // 1 MiB

pub const WINDOWS_ENGINE_ASSET_NAME: &str = "botseat-engine-windows-x86_64.tar.gz";

/// Canonical macOS managed engine asset filenames `(runtime_tar_gz, vm_qcow2)` for current host arch.
pub const fn current_macos_engine_assets() -> (&'static str, &'static str) {
    #[cfg(target_arch = "aarch64")]
    {
        (
            "botseat-engine-darwin-arm64.tar.gz",
            "botseat-engine-darwin-arm64.qcow2",
        )
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        (
            "botseat-engine-darwin-x86_64.tar.gz",
            "botseat-engine-darwin-x86_64.qcow2",
        )
    }
}

/// Configuration for downloading and verifying managed engine release assets.
#[derive(Debug, Clone)]
pub struct EngineAssetConfig {
    pub repository: String,
    pub version: String,
    pub base_url_override: Option<String>,
    pub allow_unsigned: bool,
    pub stall_timeout: Duration,
    pub header_timeout: Duration,
    pub max_attempts: u32,
    pub retry_backoff: Duration,
    pub max_asset_bytes: u64,
}

impl EngineAssetConfig {
    pub fn from_inputs(
        repository: Option<&str>,
        version: Option<&str>,
        base_url_override: Option<&str>,
        env: &BTreeMap<String, String>,
        allow_unsigned: bool,
    ) -> Self {
        let repo = repository
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                env.get("BOTSEAT_REPOSITORY")
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(DEFAULT_REPOSITORY)
            .to_owned();
        let ver = version
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(env!("CARGO_PKG_VERSION"))
            .to_owned();
        let base = base_url_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                env.get("BOTSEAT_RELEASE_BASE_URL")
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(|s| s.trim_end_matches('/').to_owned());

        Self {
            repository: repo,
            version: ver,
            base_url_override: base,
            allow_unsigned,
            stall_timeout: DEFAULT_STALL_TIMEOUT,
            header_timeout: DEFAULT_HEADER_TIMEOUT,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            retry_backoff: DEFAULT_RETRY_BACKOFF,
            max_asset_bytes: DEFAULT_MAX_ENGINE_ASSET_BYTES,
        }
    }

    pub fn release_base_url(&self) -> String {
        if let Some(base) = &self.base_url_override {
            return base.trim_end_matches('/').to_owned();
        }
        let tag = if self.version.starts_with('v') {
            self.version.clone()
        } else {
            format!("v{}", self.version)
        };
        format!(
            "https://github.com/{}/releases/download/{tag}",
            self.repository
        )
    }

    pub fn asset_url(&self, filename: &str) -> String {
        format!("{}/{}", self.release_base_url(), filename)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedContentRange {
    start: u64,
    end: u64,
    total: Option<u64>,
}

fn parse_content_range(header: &str) -> Option<ParsedContentRange> {
    let trimmed = header.trim();
    let rest = trimmed
        .strip_prefix("bytes ")
        .or_else(|| trimmed.strip_prefix("BYTES "))?;
    let (range_part, total_part) = rest.split_once('/')?;
    let (start_s, end_s) = range_part.split_once('-')?;
    let start: u64 = start_s.trim().parse().ok()?;
    let end: u64 = end_s.trim().parse().ok()?;
    if end < start {
        return None;
    }
    let total = if total_part.trim() == "*" {
        None
    } else {
        let t: u64 = total_part.trim().parse().ok()?;
        if end >= t {
            return None;
        }
        Some(t)
    };
    Some(ParsedContentRange { start, end, total })
}

fn validate_safe_filename(filename: &str) -> CliResult<()> {
    if filename.is_empty()
        || filename == "."
        || filename == ".."
        || filename.contains('/')
        || filename.contains('\\')
    {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid engine asset filename `{filename}`."),
        ));
    }
    Ok(())
}

/// Extract the unique expected SHA-256 hex digest for `filename` from `SHA256SUMS`.
pub fn lookup_sha256_in_sums(sums_text: &str, filename: &str) -> CliResult<String> {
    let mut matches = Vec::new();
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(raw_name) = parts.next() else {
            continue;
        };
        let cleaned = raw_name.trim_start_matches('*').trim_start_matches("./");
        if cleaned == filename && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            matches.push(hash.to_ascii_lowercase());
        }
    }
    if matches.len() != 1 {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("SHA256SUMS does not contain a unique valid digest for `{filename}`."),
        ));
    }
    Ok(matches.remove(0))
}

/// Compute lowercase hex SHA-256 of a file using streaming 64 KiB reads (constant memory).
pub fn sha256_file_streaming(path: &Path) -> CliResult<String> {
    let mut file = File::open(path).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Failed to open `{}` for SHA-256 check: {e}", path.display()),
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "Failed to read `{}` during SHA-256 check: {e}",
                    path.display()
                ),
            )
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn file_url_to_path(url: &str) -> Option<PathBuf> {
    if !url.starts_with("file://") {
        return None;
    }
    Some(
        reqwest::Url::parse(url)
            .ok()
            .and_then(|u| u.to_file_path().ok())
            .unwrap_or_else(|| PathBuf::from(url.strip_prefix("file://").unwrap_or(url))),
    )
}

fn verify_file_sha256(path: &Path, filename: &str, expected_sha256: &str) -> CliResult<()> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Cannot stat downloaded asset `{filename}`: {e}"),
        )
    })?;
    if !meta.file_type().is_file() || meta.len() == 0 {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Downloaded asset `{filename}` is empty or not a regular file."),
        ));
    }
    let actual = sha256_file_streaming(path)?;
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("SHA-256 mismatch for `{filename}`: expected {expected_sha256}, got {actual}"),
        ));
    }
    Ok(())
}

/// Download a managed engine release asset into `dest_dir/filename` with HTTP `Range` resume,
/// `SHA256SUMS` verification, and constant-memory Sigstore verification (`SHA256SUMS.sigstore.json`
/// combined with streaming 64 KiB SHA-256 over the asset file so multi-hundred-MiB images are
/// never loaded into RAM).
pub async fn download_engine_asset(
    dest_dir: &Path,
    filename: &str,
    config: &EngineAssetConfig,
) -> CliResult<PathBuf> {
    validate_safe_filename(filename)?;
    ensure_dir_0700(dest_dir)?;

    let client = Client::builder()
        .connect_timeout(config.header_timeout)
        .user_agent(format!("botseat-cli/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| CliError::unknown(format!("HTTP client init failed: {e}")))?;

    let sums_url = config.asset_url("SHA256SUMS");
    let sums_bytes = fetch_metadata_with_retry(&client, &sums_url, config).await?;
    if !config.allow_unsigned {
        // Verify the compact SHA256SUMS manifest cryptographically via Sigstore OIDC before
        // accepting any digest or downloading large engine artifacts (constant memory).
        let sig_url = config.asset_url("SHA256SUMS.sigstore.json");
        let sig_bytes = fetch_metadata_with_retry(&client, &sig_url, config).await?;
        verify_sigstore_bundle(&sig_bytes, &sums_bytes, &config.repository, &config.version)?;
    }
    let sums_text = String::from_utf8(sums_bytes).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("SHA256SUMS is not valid UTF-8: {e}"),
        )
    })?;
    let expected_sha256 = lookup_sha256_in_sums(&sums_text, filename)?;

    let dest = dest_dir.join(filename);
    let partial = dest_dir.join(format!("{filename}.part"));

    // Reuse cached file immediately if it already matches the verified SHA-256 digest.
    if let Ok(meta) = std::fs::symlink_metadata(&dest)
        && meta.file_type().is_file()
        && meta.len() <= config.max_asset_bytes
        && verify_file_sha256(&dest, filename, &expected_sha256).is_ok()
    {
        return Ok(dest);
    }

    let asset_url = config.asset_url(filename);
    let max_attempts = config.max_attempts.max(1);
    let mut last_err: Option<CliError> = None;

    for attempt in 1..=max_attempts {
        match download_to_partial_file(&client, &asset_url, &partial, config).await {
            Ok(()) => {
                last_err = None;
                break;
            }
            Err(err) if err.code == DeployErrorCode::AssetVerificationFailed => {
                let _ = std::fs::remove_file(&partial);
                return Err(err);
            }
            Err(err) => {
                last_err = Some(err);
                if attempt < max_attempts && !config.retry_backoff.is_zero() {
                    tokio::time::sleep(config.retry_backoff * attempt).await;
                }
            }
        }
    }

    if let Some(err) = last_err {
        return Err(err);
    }

    if let Err(err) = verify_file_sha256(&partial, filename, &expected_sha256) {
        let _ = std::fs::remove_file(&partial);
        let _ = std::fs::remove_file(&dest);
        return Err(err);
    }

    std::fs::rename(&partial, &dest).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            format!(
                "Failed to commit verified asset `{}` -> `{}`: {e}",
                partial.display(),
                dest.display()
            ),
        )
    })?;

    Ok(dest)
}

async fn fetch_metadata_with_retry(
    client: &Client,
    url: &str,
    config: &EngineAssetConfig,
) -> CliResult<Vec<u8>> {
    let max_attempts = config.max_attempts.max(1);
    let mut last_err = None;
    for attempt in 1..=max_attempts {
        match fetch_metadata_once(client, url, config).await {
            Ok(bytes) => return Ok(bytes),
            Err(err) if err.code == DeployErrorCode::AssetVerificationFailed => return Err(err),
            Err(err) => {
                last_err = Some(err);
                if attempt < max_attempts && !config.retry_backoff.is_zero() {
                    tokio::time::sleep(config.retry_backoff * attempt).await;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            format!("Failed to download metadata `{url}`"),
        )
    }))
}

async fn fetch_metadata_once(
    client: &Client,
    url: &str,
    config: &EngineAssetConfig,
) -> CliResult<Vec<u8>> {
    if let Some(path) = file_url_to_path(url) {
        let meta = std::fs::metadata(&path).map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "Required release metadata missing at `{}`: {e}",
                    path.display()
                ),
            )
        })?;
        if meta.len() > METADATA_LIMIT_BYTES {
            return Err(CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Release metadata `{}` exceeds 1 MiB limit.", path.display()),
            ));
        }
        return std::fs::read(&path).map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Failed to read `{}`: {e}", path.display()),
            )
        });
    }

    let mut resp = tokio::time::timeout(config.header_timeout, client.get(url).send())
        .await
        .map_err(|_| {
            CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Timed out waiting for response headers from `{url}`"),
            )
        })?
        .map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Request to `{url}` failed: {e}"),
            )
        })?;

    if matches!(resp.status(), StatusCode::NOT_FOUND | StatusCode::GONE) {
        return Err(CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!(
                "Required engine release metadata is missing: `{url}` (HTTP {})",
                resp.status()
            ),
        ));
    }
    if !resp.status().is_success() {
        return Err(CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            format!("Metadata download `{url}` returned HTTP {}", resp.status()),
        ));
    }

    if let Some(cl) = parse_header_u64(resp.headers().get(CONTENT_LENGTH))
        && cl > METADATA_LIMIT_BYTES
    {
        return Err(CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            format!("Metadata `{url}` exceeds 1 MiB limit ({cl} bytes)"),
        ));
    }

    let mut out = Vec::new();
    while let Some(chunk) = tokio::time::timeout(config.stall_timeout, resp.chunk())
        .await
        .map_err(|_| {
            CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Stalled reading metadata `{url}`"),
            )
        })?
        .map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Stream error reading metadata `{url}`: {e}"),
            )
        })?
    {
        if (out.len() as u64).saturating_add(chunk.len() as u64) > METADATA_LIMIT_BYTES {
            return Err(CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Metadata `{url}` exceeded 1 MiB limit"),
            ));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

async fn download_to_partial_file(
    client: &Client,
    url: &str,
    partial_path: &Path,
    config: &EngineAssetConfig,
) -> CliResult<()> {
    if let Some(src) = file_url_to_path(url) {
        let meta = std::fs::metadata(&src).map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!("Required engine asset missing at `{}`: {e}", src.display()),
            )
        })?;
        if meta.len() > config.max_asset_bytes {
            return Err(CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!(
                    "Engine asset `{}` exceeds maximum size limit.",
                    src.display()
                ),
            ));
        }
        let mut reader = File::open(&src).map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Failed to open `{}`: {e}", src.display()),
            )
        })?;
        let mut writer = open_fresh_partial(partial_path)?;
        std::io::copy(&mut reader, &mut writer).map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Failed to copy `{}`: {e}", src.display()),
            )
        })?;
        writer.flush().map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Failed to flush `{}`: {e}", partial_path.display()),
            )
        })?;
        return Ok(());
    }

    let mut force_restart = false;
    let mut restarted = false;

    loop {
        let resume_offset = if force_restart {
            0
        } else {
            existing_partial_size(partial_path, config.max_asset_bytes)
        };

        let mut req = client.get(url);
        if resume_offset > 0 {
            req = req.header(RANGE, format!("bytes={resume_offset}-"));
        }

        let mut resp = tokio::time::timeout(config.header_timeout, req.send())
            .await
            .map_err(|_| {
                CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!("Timed out waiting for headers from `{url}`"),
                )
            })?
            .map_err(|e| {
                CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!("Failed to connect to `{url}`: {e}"),
                )
            })?;

        let status = resp.status();
        if matches!(status, StatusCode::NOT_FOUND | StatusCode::GONE) {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!("Required engine release asset is missing: `{url}` (HTTP {status})"),
            ));
        }

        if status == StatusCode::RANGE_NOT_SATISFIABLE && resume_offset > 0 && !restarted {
            let _ = std::fs::remove_file(partial_path);
            force_restart = true;
            restarted = true;
            continue;
        }

        let content_length = parse_header_u64(resp.headers().get(CONTENT_LENGTH));
        let (append_mode, expected_body_bytes, range_total) = if status
            == StatusCode::PARTIAL_CONTENT
        {
            let range = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range);
            let Some(range) = range else {
                if !restarted {
                    let _ = std::fs::remove_file(partial_path);
                    force_restart = true;
                    restarted = true;
                    continue;
                }
                return Err(CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!("Invalid Content-Range header from `{url}`"),
                ));
            };
            if resume_offset > 0 && range.start != resume_offset {
                if !restarted {
                    let _ = std::fs::remove_file(partial_path);
                    force_restart = true;
                    restarted = true;
                    continue;
                }
                return Err(CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!(
                        "Server ignored Range offset {resume_offset} (got start {})",
                        range.start
                    ),
                ));
            }
            if resume_offset == 0 && range.start != 0 {
                return Err(CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!("Unexpected non-zero Content-Range start {}", range.start),
                ));
            }
            let range_len = range.end - range.start + 1;
            if range.total.is_some_and(|t| t > config.max_asset_bytes)
                || resume_offset.saturating_add(range_len) > config.max_asset_bytes
                || content_length.is_some_and(|cl| cl != range_len)
            {
                return Err(CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!("Engine asset `{url}` exceeds size limit or mismatched Content-Length"),
                ));
            }
            (resume_offset > 0, Some(range_len), range.total)
        } else if status == StatusCode::OK {
            if content_length.is_some_and(|cl| cl > config.max_asset_bytes) {
                return Err(CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!("Engine asset `{url}` exceeds maximum size limit"),
                ));
            }
            (false, content_length, None)
        } else {
            return Err(CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Engine asset download `{url}` returned HTTP {status}"),
            ));
        };

        let mut total_bytes = if append_mode { resume_offset } else { 0 };
        let mut file = if append_mode {
            open_partial_for_append(partial_path, resume_offset)?
        } else {
            open_fresh_partial(partial_path)?
        };

        let mut received_bytes: u64 = 0;
        loop {
            let next_chunk = tokio::time::timeout(config.stall_timeout, resp.chunk())
                .await
                .map_err(|_| {
                    CliError::new(
                        DeployErrorCode::AssetDownloadFailed,
                        format!(
                            "Download of `{url}` stalled for {}s",
                            config.stall_timeout.as_secs()
                        ),
                    )
                })?
                .map_err(|e| {
                    CliError::new(
                        DeployErrorCode::AssetDownloadFailed,
                        format!("Stream error downloading `{url}`: {e}"),
                    )
                })?;

            let Some(chunk) = next_chunk else {
                break;
            };
            let next_total = total_bytes.saturating_add(chunk.len() as u64);
            if next_total > config.max_asset_bytes {
                drop(file);
                let _ = std::fs::remove_file(partial_path);
                return Err(CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!("Engine asset `{url}` exceeded maximum size limit"),
                ));
            }
            file.write_all(&chunk).map_err(|e| {
                CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!("Failed writing `{}`: {e}", partial_path.display()),
                )
            })?;
            total_bytes = next_total;
            received_bytes = received_bytes.saturating_add(chunk.len() as u64);
        }
        file.flush().map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Failed flushing `{}`: {e}", partial_path.display()),
            )
        })?;
        drop(file);

        if let Some(expected) = expected_body_bytes
            && received_bytes != expected
        {
            if received_bytes > expected {
                let _ = std::fs::remove_file(partial_path);
            }
            return Err(CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!(
                    "Truncated download for `{url}`: received {received_bytes} bytes, expected {expected}"
                ),
            ));
        }

        if let Some(total) = range_total
            && total_bytes < total
        {
            if received_bytes == 0 {
                return Err(CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!("Zero-progress partial download for `{url}`"),
                ));
            }
            force_restart = false;
            continue;
        }

        return Ok(());
    }
}

fn parse_header_u64(value: Option<&reqwest::header::HeaderValue>) -> Option<u64> {
    value?.to_str().ok()?.trim().parse::<u64>().ok()
}

fn existing_partial_size(path: &Path, limit: u64) -> u64 {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() && meta.len() <= limit => meta.len(),
        Ok(_) => {
            let _ = std::fs::remove_file(path);
            0
        }
        Err(_) => 0,
    }
}

fn open_fresh_partial(path: &Path) -> CliResult<File> {
    let _ = std::fs::remove_file(path);
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            format!("Failed to create `{}`: {e}", path.display()),
        )
    })
}

fn open_partial_for_append(path: &Path, expected_size: u64) -> CliResult<File> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            format!("Failed to stat partial file `{}`: {e}", path.display()),
        )
    })?;
    if !meta.file_type().is_file() || meta.len() != expected_size {
        return Err(CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            format!("Partial file `{}` changed unexpectedly", path.display()),
        ));
    }
    OpenOptions::new().append(true).open(path).map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            format!("Failed to open `{}` for append: {e}", path.display()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_content_range_and_sha256sums() {
        assert_eq!(
            parse_content_range("bytes 100-199/500"),
            Some(ParsedContentRange {
                start: 100,
                end: 199,
                total: Some(500)
            })
        );
        assert_eq!(
            parse_content_range("bytes 0-10/*"),
            Some(ParsedContentRange {
                start: 0,
                end: 10,
                total: None
            })
        );
        assert_eq!(parse_content_range("bytes 100-50/500"), None);
        assert_eq!(parse_content_range("bytes 0-500/500"), None);

        let digest = "a".repeat(64);
        let sums = format!("{digest}  *botseat-engine-darwin-arm64.tar.gz\n");
        assert_eq!(
            lookup_sha256_in_sums(&sums, "botseat-engine-darwin-arm64.tar.gz").unwrap(),
            digest
        );
        assert!(lookup_sha256_in_sums(&sums, "missing.tar.gz").is_err());
    }

    #[tokio::test]
    async fn resumes_via_http_206_reuses_cache_recovers_416_and_rejects_tampered_sha_or_sig() {
        let payload: Vec<u8> = (0..(96 * 1024)).map(|i| (i % 251) as u8).collect();
        let payload_sha = {
            let mut h = Sha256::new();
            h.update(&payload);
            hex::encode(h.finalize())
        };
        let asset_name = "botseat-engine-darwin-arm64.tar.gz";
        let sums_good = format!("{payload_sha}  {asset_name}\n");
        let sums_bad = format!("{}  {asset_name}\n", "0".repeat(64));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let asset_hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = asset_hits.clone();
        let payload_srv = payload.clone();
        let sums_good_srv = sums_good.clone();
        let sums_bad_srv = sums_bad.clone();

        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let hits = hits_srv.clone();
                let data = payload_srv.clone();
                let sg = sums_good_srv.clone();
                let sb = sums_bad_srv.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("");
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

                    match path {
                        "/good/SHA256SUMS" => {
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sg.len(),
                                sg
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                        "/badsha/SHA256SUMS" => {
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sb.len(),
                                sb
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                        "/badsig/SHA256SUMS" => {
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                sg.len(),
                                sg
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                        "/badsig/SHA256SUMS.sigstore.json" => {
                            let bogus = r#"{"messageSignature":{"signature":"AAAA"}}"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                bogus.len(),
                                bogus
                            );
                            let _ = sock.write_all(resp.as_bytes()).await;
                        }
                        "/good/botseat-engine-darwin-arm64.tar.gz" => {
                            let n_hit = hits.fetch_add(1, Ordering::SeqCst);
                            if n_hit == 0 {
                                // Drop connection midway after 32 KiB.
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    data.len()
                                );
                                let _ = sock.write_all(hdr.as_bytes()).await;
                                let _ = sock.write_all(&data[..32 * 1024]).await;
                            } else if let Some(start) = range_start {
                                if start >= data.len() {
                                    let _ = sock
                                        .write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                        .await;
                                } else {
                                    let slice = &data[start..];
                                    let hdr = format!(
                                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                        start,
                                        data.len() - 1,
                                        data.len(),
                                        slice.len()
                                    );
                                    let _ = sock.write_all(hdr.as_bytes()).await;
                                    let _ = sock.write_all(slice).await;
                                }
                            } else {
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    data.len()
                                );
                                let _ = sock.write_all(hdr.as_bytes()).await;
                                let _ = sock.write_all(&data).await;
                            }
                        }
                        "/badsha/botseat-engine-darwin-arm64.tar.gz"
                        | "/badsig/botseat-engine-darwin-arm64.tar.gz" => {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                data.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(&data).await;
                        }
                        _ => {
                            let _ = sock
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });

        let tmp = tempfile::tempdir().unwrap();
        let good_cfg = EngineAssetConfig {
            repository: DEFAULT_REPOSITORY.to_owned(),
            version: "0.1.0".to_owned(),
            base_url_override: Some(format!("http://127.0.0.1:{port}/good")),
            allow_unsigned: true,
            stall_timeout: Duration::from_secs(5),
            header_timeout: Duration::from_secs(5),
            max_attempts: 3,
            retry_backoff: Duration::from_millis(10),
            max_asset_bytes: 1024 * 1024,
        };

        // 1. First request truncates at 32 KiB; automatic retry resumes via HTTP 206!
        let path = download_engine_asset(tmp.path(), asset_name, &good_cfg)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), payload);
        assert_eq!(asset_hits.load(Ordering::SeqCst), 2);
        assert!(!tmp.path().join(format!("{asset_name}.part")).exists());

        // 2. Second call reuses verified cached asset without hitting asset endpoint again.
        let path2 = download_engine_asset(tmp.path(), asset_name, &good_cfg)
            .await
            .unwrap();
        assert_eq!(path2, path);
        assert_eq!(asset_hits.load(Ordering::SeqCst), 2);

        // 3. Stale oversized .part triggers 416 -> automatic clean restart from byte 0.
        let tmp_416 = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp_416.path().join(format!("{asset_name}.part")),
            vec![0u8; payload.len() + 1024],
        )
        .unwrap();
        let path3 = download_engine_asset(tmp_416.path(), asset_name, &good_cfg)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&path3).unwrap(), payload);

        // 4. Bad SHA-256 fails closed and cleans up .part.
        let tmp_badsha = tempfile::tempdir().unwrap();
        let mut bad_sha_cfg = good_cfg.clone();
        bad_sha_cfg.base_url_override = Some(format!("http://127.0.0.1:{port}/badsha"));
        let err = download_engine_asset(tmp_badsha.path(), asset_name, &bad_sha_cfg)
            .await
            .unwrap_err();
        assert_eq!(err.code, DeployErrorCode::AssetVerificationFailed);
        assert!(!tmp_badsha.path().join(asset_name).exists());
        assert!(
            !tmp_badsha
                .path()
                .join(format!("{asset_name}.part"))
                .exists()
        );

        // 5. Invalid Sigstore bundle fails closed when allow_unsigned=false.
        let tmp_badsig = tempfile::tempdir().unwrap();
        let mut bad_sig_cfg = good_cfg.clone();
        bad_sig_cfg.base_url_override = Some(format!("http://127.0.0.1:{port}/badsig"));
        bad_sig_cfg.allow_unsigned = false;
        let err_sig = download_engine_asset(tmp_badsig.path(), asset_name, &bad_sig_cfg)
            .await
            .unwrap_err();
        assert_eq!(err_sig.code, DeployErrorCode::AssetVerificationFailed);
        assert!(!tmp_badsig.path().join(asset_name).exists());
    }
}
