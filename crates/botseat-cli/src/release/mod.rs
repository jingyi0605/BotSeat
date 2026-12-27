//! Release version/channel policy, official GitHub release URLs, SHA256SUMS + Sigstore verification,
//! and managed-engine multi-mirror image pull speed probing.

pub mod assets;
pub mod image_pull;
pub mod verify;

use std::io::Cursor;
use std::path::{Component, Path};
use std::time::Duration;

use flate2::read::GzDecoder;
use reqwest::Client;
use semver::Version;
use tar::Archive;

use crate::config::manifest::DEFAULT_REPOSITORY;
use crate::errors::{CliError, CliResult, DeployErrorCode};

/// Resolve the base URL for release assets (custom override or official GitHub Releases).
pub fn release_base_url(
    repository: &str,
    version: &str,
    base_url_override: Option<&str>,
) -> String {
    if let Some(base) = base_url_override.map(str::trim).filter(|s| !s.is_empty()) {
        return base.trim_end_matches('/').to_owned();
    }
    let repo = if repository.trim().is_empty() {
        DEFAULT_REPOSITORY
    } else {
        repository.trim()
    };
    let tag = if version.starts_with('v') {
        version.to_owned()
    } else {
        format!("v{version}")
    };
    format!("https://github.com/{repo}/releases/download/{tag}")
}

/// Official GitHub release download URL for `compose.yaml` (no untrusted third-party proxies by default).
pub fn compose_release_urls(repository: &str, version: &str) -> Vec<String> {
    compose_release_urls_with_base(repository, version, None)
}

pub fn compose_release_urls_with_base(
    repository: &str,
    version: &str,
    base_url_override: Option<&str>,
) -> Vec<String> {
    vec![format!(
        "{}/compose.yaml",
        release_base_url(repository, version, base_url_override)
    )]
}

pub fn checksums_release_urls(repository: &str, version: &str) -> Vec<String> {
    checksums_release_urls_with_base(repository, version, None)
}

pub fn checksums_release_urls_with_base(
    repository: &str,
    version: &str,
    base_url_override: Option<&str>,
) -> Vec<String> {
    vec![format!(
        "{}/SHA256SUMS",
        release_base_url(repository, version, base_url_override)
    )]
}

pub fn signature_release_urls(repository: &str, version: &str) -> Vec<String> {
    signature_release_urls_with_base(repository, version, None)
}

pub fn signature_release_urls_with_base(
    repository: &str,
    version: &str,
    base_url_override: Option<&str>,
) -> Vec<String> {
    let base = release_base_url(repository, version, base_url_override);
    vec![
        format!("{base}/SHA256SUMS.sigstore.json"),
        format!("{base}/compose.yaml.sigstore.json"),
    ]
}

pub const WEB_BUNDLE_ASSET_NAME: &str = "botseat-web.tar.gz";

/// Download URLs for platform-specific native `botseat-daemon` binary & Sigstore bundle
/// (prefers unified `SHA256SUMS.sigstore.json`, falling back to legacy per-asset bundle).
pub fn daemon_binary_release_urls_with_base(
    repository: &str,
    version: &str,
    base_url_override: Option<&str>,
) -> (String, Vec<String>, Vec<String>) {
    let base = release_base_url(repository, version, base_url_override);
    let asset = current_platform_daemon_asset_name().to_owned();
    let bin_url = format!("{base}/{asset}");
    let sig_urls = vec![
        format!("{base}/SHA256SUMS.sigstore.json"),
        format!("{bin_url}.sigstore.json"),
    ];
    (asset, vec![bin_url], sig_urls)
}

/// Platform-specific release asset name for native `botseat-daemon`.
pub const fn current_platform_daemon_asset_name() -> &'static str {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "botseat-daemon-linux-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "botseat-daemon-linux-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "botseat-daemon-darwin-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "botseat-daemon-darwin-x86_64"
    }
    #[cfg(target_os = "windows")]
    {
        "botseat-daemon-windows-x86_64.exe"
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        target_os = "windows"
    )))]
    {
        "botseat-daemon"
    }
}

/// Download URLs for the platform-independent static Hosted Web UI bundle (`botseat-web.tar.gz`).
pub fn web_bundle_release_urls_with_base(
    repository: &str,
    version: &str,
    base_url_override: Option<&str>,
) -> (String, Vec<String>, Vec<String>) {
    let base = release_base_url(repository, version, base_url_override);
    let asset = WEB_BUNDLE_ASSET_NAME.to_owned();
    let tar_url = format!("{base}/{asset}");
    let sig_urls = vec![
        format!("{base}/SHA256SUMS.sigstore.json"),
        format!("{tar_url}.sigstore.json"),
    ];
    (asset, vec![tar_url], sig_urls)
}

/// Returns true if `SHA256SUMS` lists an entry for `asset_name`.
pub fn sums_contains_asset(sums_text: &str, asset_name: &str) -> bool {
    sums_text.lines().any(|line| {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return false;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            return false;
        };
        let Some(name) = parts.next() else {
            return false;
        };
        hash.len() == 64 && name.trim_start_matches('*').trim_start_matches("./") == asset_name
    })
}

/// Safely extract a verified `botseat-web.tar.gz` archive into `dest_dir`, strictly rejecting
/// path traversal (`..`), absolute paths, and symlink/hardlink entries.
pub fn extract_web_bundle_to_dir(tar_gz_bytes: &[u8], dest_dir: &Path) -> CliResult<()> {
    if dest_dir.exists() {
        std::fs::remove_dir_all(dest_dir)?;
    }
    std::fs::create_dir_all(dest_dir)?;

    let decoder = GzDecoder::new(Cursor::new(tar_gz_bytes));
    let mut archive = Archive::new(decoder);
    let entries = archive.entries().map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!("Invalid web bundle tar.gz archive: {e}"),
        )
    })?;

    for entry_res in entries {
        let mut entry = entry_res.map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!("Failed reading entry in web bundle archive: {e}"),
            )
        })?;
        let entry_type = entry.header().entry_type();
        if !(entry_type.is_file() || entry_type.is_dir()) {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                "Web bundle archive contains forbidden non-regular entry (symlink/hardlink/device).",
            ));
        }
        let rel_path = entry
            .path()
            .map_err(|e| {
                CliError::new(
                    DeployErrorCode::AssetVerificationFailed,
                    format!("Invalid path in web bundle archive: {e}"),
                )
            })?
            .into_owned();
        if rel_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err(CliError::new(
                DeployErrorCode::AssetVerificationFailed,
                format!(
                    "Web bundle archive contains unsafe path `{}`.",
                    rel_path.display()
                ),
            ));
        }
        let out_path = dest_dir.join(&rel_path);
        if entry_type.is_dir() {
            std::fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            entry.unpack(&out_path).map_err(|e| {
                CliError::new(
                    DeployErrorCode::AssetDownloadFailed,
                    format!("Failed extracting `{}`: {e}", out_path.display()),
                )
            })?;
        }
    }
    Ok(())
}

/// Download URLs for platform-specific single-static `botseat` CLI binary & Sigstore bundle.
pub fn cli_binary_release_urls(
    repository: &str,
    version: &str,
) -> (String, Vec<String>, Vec<String>) {
    cli_binary_release_urls_with_base(repository, version, None)
}

pub fn cli_binary_release_urls_with_base(
    repository: &str,
    version: &str,
    base_url_override: Option<&str>,
) -> (String, Vec<String>, Vec<String>) {
    let base = release_base_url(repository, version, base_url_override);
    let asset = current_platform_cli_asset_name().to_owned();
    let bin_url = format!("{base}/{asset}");
    let sig_urls = vec![
        format!("{base}/SHA256SUMS.sigstore.json"),
        format!("{bin_url}.sigstore.json"),
    ];
    (asset, vec![bin_url], sig_urls)
}

/// Select the newest release version for `channel` (`stable` or `beta`) from a GitHub Releases API JSON payload.
pub fn select_release_version_for_channel(
    payload: &serde_json::Value,
    channel: &str,
) -> CliResult<String> {
    let allow_prerelease = channel.trim().eq_ignore_ascii_case("beta");
    let mut best: Option<(Version, String)> = None;

    let mut consider = |obj: &serde_json::Map<String, serde_json::Value>| {
        if obj.get("draft").and_then(serde_json::Value::as_bool) == Some(true) {
            return;
        }
        let is_gh_prerelease = obj
            .get("prerelease")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let Some(tag) = obj.get("tag_name").and_then(serde_json::Value::as_str) else {
            return;
        };
        let Ok(parsed) = parse_semver_lenient(tag) else {
            return;
        };
        if !allow_prerelease && (is_gh_prerelease || !parsed.pre.is_empty()) {
            return;
        }
        let normalized = parsed.to_string();
        if best.as_ref().is_none_or(|(b, _)| parsed > *b) {
            best = Some((parsed, normalized));
        }
    };

    if let Some(arr) = payload.as_array() {
        for item in arr {
            if let Some(obj) = item.as_object() {
                consider(obj);
            }
        }
    } else if let Some(obj) = payload.as_object() {
        consider(obj);
    }

    best.map(|(_, ver)| ver).ok_or_else(|| {
        CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            format!("No matching release found for update channel `{channel}`."),
        )
    })
}

/// Resolve the newest published release version from GitHub Releases for `channel` (`stable` or `beta`).
pub async fn resolve_latest_release_version(
    repository: &str,
    channel: &str,
    api_base_override: Option<&str>,
) -> CliResult<String> {
    let repo = if repository.trim().is_empty() {
        DEFAULT_REPOSITORY
    } else {
        repository.trim()
    };
    let api_base = api_base_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://api.github.com")
        .trim_end_matches('/');
    let allow_prerelease = channel.trim().eq_ignore_ascii_case("beta");
    let url = if allow_prerelease {
        format!("{api_base}/repos/{repo}/releases?per_page=10")
    } else {
        format!("{api_base}/repos/{repo}/releases/latest")
    };

    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent(format!("botseat-cli/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| CliError::unknown(format!("HTTP client init failed: {e}")))?;

    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| {
            CliError::new(
                DeployErrorCode::AssetDownloadFailed,
                format!("Failed to query GitHub releases at `{url}`: {e}"),
            )
        })?;
    if !resp.status().is_success() {
        return Err(CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            format!(
                "GitHub releases API `{url}` returned HTTP {}",
                resp.status()
            ),
        ));
    }
    let payload: serde_json::Value = resp.json().await.map_err(|e| {
        CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            format!("Invalid JSON from GitHub releases API `{url}`: {e}"),
        )
    })?;
    select_release_version_for_channel(&payload, channel)
}

pub const fn current_platform_cli_asset_name() -> &'static str {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "botseat-linux-x86_64"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "botseat-linux-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "botseat-darwin-arm64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "botseat-darwin-x86_64"
    }
    #[cfg(target_os = "windows")]
    {
        "botseat-windows-x86_64.exe"
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        target_os = "windows"
    )))]
    {
        "botseat"
    }
}

/// Enforce upgrade channel & downgrade policy (Spec 003 Requirement 4.2).
/// Note: same-version updates are permitted (idempotent re-apply) unless disallowed by caller.
pub fn check_version_policy(
    current_version: &str,
    target_version: &str,
    channel: &str,
    allow_downgrade: bool,
    allow_prerelease: bool,
    _force: bool,
) -> CliResult<()> {
    let cur = parse_semver_lenient(current_version)?;
    let tgt = parse_semver_lenient(target_version)?;

    let is_prerelease = !tgt.pre.is_empty();
    let beta_channel = channel.trim().eq_ignore_ascii_case("beta");
    if is_prerelease && !allow_prerelease && !beta_channel {
        return Err(CliError::invalid_input(format!(
            "Target version `{target_version}` is a prerelease and is blocked on the `stable` channel. Pass `--allow-prerelease` or set `BOTSEAT_UPDATE_CHANNEL=beta`."
        )));
    }

    if tgt < cur && !allow_downgrade {
        return Err(CliError::invalid_input(format!(
            "Refusing to downgrade from `{current_version}` to `{target_version}`. Pass `--allow-downgrade` to allow downgrades."
        )));
    }

    Ok(())
}

/// Parse a SemVer string, tolerating leading `v`.
pub fn parse_semver_lenient(raw: &str) -> CliResult<Version> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    Version::parse(cleaned)
        .map_err(|e| CliError::invalid_input(format!("Invalid semantic version `{raw}`: {e}")))
}

/// Normalize a SemVer string by stripping any leading `v`/`V` and validating syntax.
pub fn normalize_version(raw: &str) -> CliResult<String> {
    Ok(parse_semver_lenient(raw)?.to_string())
}

/// Download raw bytes trying each candidate URL in order (supports `file://` for offline/local paths).
pub async fn download_with_fallback(urls: &[String], timeout: Duration) -> CliResult<Vec<u8>> {
    if urls.is_empty() {
        return Err(CliError::new(
            DeployErrorCode::AssetDownloadFailed,
            "No download URLs configured.",
        ));
    }

    let client = Client::builder()
        .timeout(timeout)
        .user_agent(format!("botseat-cli/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| CliError::unknown(format!("HTTP client init failed: {e}")))?;

    let mut last_err = String::new();
    for url in urls {
        if url.starts_with("file://") {
            let local_path = reqwest::Url::parse(url)
                .ok()
                .and_then(|u| u.to_file_path().ok())
                .unwrap_or_else(|| {
                    std::path::PathBuf::from(url.strip_prefix("file://").unwrap_or(url))
                });
            match std::fs::read(&local_path) {
                Ok(bytes) => return Ok(bytes),
                Err(e) => {
                    last_err = format!("{url}: {e}");
                    continue;
                }
            }
        }
        match client.get(url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                Ok(bytes) => return Ok(bytes.to_vec()),
                Err(e) => last_err = format!("{url}: read body failed: {e}"),
            },
            Ok(resp) => {
                last_err = format!("{url}: HTTP {}", resp.status());
            }
            Err(e) => {
                last_err = format!("{url}: {e}");
            }
        }
    }

    Err(CliError::new(
        DeployErrorCode::AssetDownloadFailed,
        format!("Failed to download release asset from all sources: {last_err}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_stable_channel_and_downgrade_rules() {
        assert!(check_version_policy("0.8.0", "0.9.0", "stable", false, false, false).is_ok());
        // Same-version re-apply is allowed without hard failure.
        assert!(check_version_policy("0.8.0", "0.8.0", "stable", false, false, false).is_ok());

        // Stable blocks prerelease unless allowed or beta channel.
        assert!(
            check_version_policy("0.8.0", "0.9.0-rc.1", "stable", false, false, false).is_err()
        );
        assert!(check_version_policy("0.8.0", "0.9.0-rc.1", "stable", false, true, false).is_ok());
        assert!(check_version_policy("0.8.0", "0.9.0-rc.1", "beta", false, false, false).is_ok());

        // Downgrade blocked by default.
        assert!(check_version_policy("0.9.0", "0.8.0", "stable", false, false, false).is_err());
        assert!(check_version_policy("0.9.0", "0.8.0", "stable", true, false, false).is_ok());
    }

    #[test]
    fn selects_github_releases_by_channel() {
        let releases = serde_json::json!([
            { "tag_name": "v0.2.0-beta.1", "draft": true, "prerelease": true },
            { "tag_name": "v0.1.0-beta.2", "draft": false, "prerelease": true },
            { "tag_name": "v0.1.0-beta.1", "draft": false, "prerelease": false },
            { "tag_name": "v0.0.9", "draft": false, "prerelease": false }
        ]);
        // Stable ignores drafts, GitHub prereleases, and SemVer prerelease suffixes even when prerelease=false.
        assert_eq!(
            select_release_version_for_channel(&releases, "stable").unwrap(),
            "0.0.9"
        );
        // Beta picks highest non-draft SemVer including prereleases.
        assert_eq!(
            select_release_version_for_channel(&releases, "beta").unwrap(),
            "0.1.0-beta.2"
        );
    }

    #[test]
    fn extracts_valid_web_bundle_and_rejects_path_traversal() {
        use flate2::Compression;
        use flate2::write::GzEncoder;

        let build_archive = |entries: &[(&str, &[u8])]| -> Vec<u8> {
            let mut gz = GzEncoder::new(Vec::new(), Compression::default());
            {
                let mut builder = tar::Builder::new(&mut gz);
                for (name, data) in entries {
                    let mut header = tar::Header::new_gnu();
                    header.set_size(data.len() as u64);
                    header.set_mode(0o644);
                    header.set_cksum();
                    builder.append_data(&mut header, *name, *data).unwrap();
                }
                builder.finish().unwrap();
            }
            gz.finish().unwrap()
        };

        let tmp = tempfile::tempdir().unwrap();
        let good = build_archive(&[
            ("index.html", b"<!doctype html><title>BotSeat</title>"),
            ("assets/app.js", b"console.log('ok');"),
        ]);
        let dst = tmp.path().join("web");
        extract_web_bundle_to_dir(&good, &dst).unwrap();
        assert!(dst.join("index.html").is_file());
        assert!(dst.join("assets/app.js").is_file());

        // Path traversal must fail closed.
        let mut gz_bad = GzEncoder::new(Vec::new(), Compression::default());
        {
            let mut builder = tar::Builder::new(&mut gz_bad);
            let mut header = tar::Header::new_gnu();
            let data = b"evil";
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            // Set raw header bytes directly so tar::Builder doesn't reject `../` before extraction.
            let name_bytes = b"../escape.txt";
            header.as_gnu_mut().unwrap().name[..name_bytes.len()].copy_from_slice(name_bytes);
            header.set_cksum();
            builder.append(&header, &data[..]).unwrap();
            builder.finish().unwrap();
        }
        let bad = gz_bad.finish().unwrap();
        let err = extract_web_bundle_to_dir(&bad, &tmp.path().join("web-bad")).unwrap_err();
        assert_eq!(err.code, DeployErrorCode::AssetVerificationFailed);
    }
}
