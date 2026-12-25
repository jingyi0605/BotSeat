//! Release version/channel policy, official GitHub release URLs, SHA256SUMS + Sigstore verification,
//! and managed-engine multi-mirror image pull speed probing.

pub mod assets;
pub mod image_pull;
pub mod verify;

use std::time::Duration;

use reqwest::Client;
use semver::Version;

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
    vec![format!(
        "{}/compose.yaml.sigstore.json",
        release_base_url(repository, version, base_url_override)
    )]
}

/// Download URLs for platform-specific single-static `botseat` CLI binary & Sigstore bundle.
pub fn cli_binary_release_urls(
    repository: &str,
    version: &str,
) -> (String, Vec<String>, Vec<String>) {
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
    let asset = current_platform_cli_asset_name().to_owned();
    let bin_url = format!("https://github.com/{repo}/releases/download/{tag}/{asset}");
    let sig_url = format!("{bin_url}.sigstore.json");
    (asset, vec![bin_url], vec![sig_url])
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
}
