use std::path::PathBuf;
use std::sync::Mutex;

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_updater::UpdaterExt;
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::error::{DesktopError, DesktopResult};
use crate::prefs::{DesktopPrefsPatch, PrefsStore};
use crate::tray::TrayController;
use crate::window::{MAIN_WINDOW_LABEL, ensure_main_window};

pub const MAX_RELEASE_NOTES_CHARS: usize = 64_000;
pub const DESKTOP_UPDATE_CHANGED_EVENT: &str = "desktop-update:changed";
const TRUNCATION_NOTICE: &str = "\n\n[Release notes truncated at 64,000 characters]";
const DEFAULT_TRACK_ENDPOINT_TEMPLATE: &str =
    "https://releases.botseat.dev/desktop/{{track}}/latest.json";
const DEFAULT_GITHUB_REPOSITORY: &str = "jingyi0605/BotSeat";

/// Failure classification aligned strictly with Spec 012 design.md §5.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesktopUpdateFailureKind {
    ServiceUnavailable,
    FeedHttpStatus,
    FeedMalformed,
    SignatureInvalid,
    DownloadFailed,
    ApplyUnsupported,
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopUpdateStatus {
    pub current_version: String,
    pub track: String,
    pub configured: bool,
    pub endpoint: Option<String>,
    pub downloaded_version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopUpdateCheckResult {
    pub current_version: String,
    pub track: String,
    pub available: bool,
    pub version: Option<String>,
    pub pub_date: Option<String>,
    pub notes: Option<String>,
    pub notes_truncated: bool,
    pub failure_kind: Option<DesktopUpdateFailureKind>,
    pub error_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
}

#[derive(Debug, Clone)]
struct GithubReleaseDownloadInfo {
    version: String,
    track: String,
    release_url: Option<String>,
    asset_name: Option<String>,
    asset_url: Option<String>,
    checksums_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopUpdateChangedEvent {
    pub phase: String,
    pub version: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub failure_kind: Option<DesktopUpdateFailureKind>,
    pub error_message: Option<String>,
}

#[derive(Default)]
pub struct DesktopUpdaterState {
    cached_notes: Mutex<Option<(String, String, bool)>>,
    downloaded_bytes: Mutex<Option<(String, Vec<u8>)>>,
    github_release: Mutex<Option<GithubReleaseDownloadInfo>>,
    downloaded_installer: Mutex<Option<(String, PathBuf)>>,
}

impl DesktopUpdaterState {
    fn set_notes(&self, version: String, notes: String, truncated: bool) {
        if let Ok(mut g) = self.cached_notes.lock() {
            *g = Some((version, notes, truncated));
        }
    }

    fn get_notes(&self, version: Option<&str>) -> Option<(String, String, bool)> {
        let g = self.cached_notes.lock().ok()?;
        let (v, notes, trunc) = g.as_ref()?;
        if version.is_none_or(|wanted| wanted == v) {
            Some((v.clone(), notes.clone(), *trunc))
        } else {
            None
        }
    }

    fn set_downloaded(&self, version: String, bytes: Vec<u8>) {
        if let Ok(mut g) = self.downloaded_bytes.lock() {
            *g = Some((version, bytes));
        }
    }

    fn set_github_release(&self, info: Option<GithubReleaseDownloadInfo>) {
        if let Ok(mut g) = self.github_release.lock() {
            *g = info;
        }
    }

    fn get_github_release(&self, track: &str) -> Option<GithubReleaseDownloadInfo> {
        let g = self.github_release.lock().ok()?;
        g.as_ref()
            .filter(|info| info.track.eq_ignore_ascii_case(track))
            .cloned()
    }

    fn set_downloaded_installer(&self, version: String, path: PathBuf) {
        if let Ok(mut g) = self.downloaded_installer.lock() {
            *g = Some((version, path));
        }
    }

    fn get_downloaded_installer(&self, expected_version: &str) -> Option<PathBuf> {
        let g = self.downloaded_installer.lock().ok()?;
        let (v, path) = g.as_ref()?;
        if v == expected_version && path.is_file() {
            Some(path.clone())
        } else {
            None
        }
    }

    fn downloaded_version(&self) -> Option<String> {
        if let Some(v) = self
            .downloaded_bytes
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|(v, _)| v.clone()))
        {
            return Some(v);
        }
        self.downloaded_installer.lock().ok().and_then(|g| {
            g.as_ref()
                .filter(|(_, p)| p.is_file())
                .map(|(v, _)| v.clone())
        })
    }

    fn take_downloaded(&self, expected_version: &str) -> Option<Vec<u8>> {
        let mut g = self.downloaded_bytes.lock().ok()?;
        if g.as_ref().is_some_and(|(v, _)| v == expected_version) {
            g.take().map(|(_, b)| b)
        } else {
            None
        }
    }
}

/// Validates update channel track (`stable` or `beta`).
pub fn validate_update_track(track: &str) -> DesktopResult<String> {
    let normalized = track.trim().to_ascii_lowercase();
    if normalized == "stable" || normalized == "beta" {
        Ok(normalized)
    } else {
        Err(DesktopError::invalid_input(
            "Update track must be 'stable' or 'beta'",
        ))
    }
}

/// Resolves the HTTPS update feed endpoint for the chosen track (`stable` / `beta`).
pub fn resolve_track_endpoint(track: &str) -> Option<Url> {
    let template = std::env::var("BOTSEAT_UPDATER_ENDPOINT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_TRACK_ENDPOINT_TEMPLATE.to_string());
    let substituted = template.trim().replace("{{track}}", track);
    let url = Url::parse(&substituted).ok()?;
    if url.scheme() == "https" {
        Some(url)
    } else {
        None
    }
}

/// Parse a SemVer string leniently (trimming optional leading `desktop-v` or `v`).
pub fn parse_semver_lenient(raw: &str) -> Option<semver::Version> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("desktop-v")
        .or_else(|| trimmed.strip_prefix("desktop-V"))
        .unwrap_or_else(|| trimmed.trim_start_matches(['v', 'V']));
    semver::Version::parse(stripped).ok()
}

/// Match the platform desktop installer asset published on GitHub Releases.
pub fn select_platform_installer_asset_for(
    assets: &[serde_json::Value],
    os: &str,
    arch: &str,
) -> Option<(String, String)> {
    let suffixes: &[&str] = match (os, arch) {
        ("windows", _) => &["-win-x86_64-setup.exe", "-setup.exe", ".msi"],
        ("macos", "aarch64") => &["-mac-arm64.dmg", "-darwin-arm64.dmg"],
        ("macos", "x86_64") => &["-mac-x86_64.dmg", "-darwin-x86_64.dmg"],
        ("linux", "aarch64") => &["-linux-aarch64.AppImage", "-linux-arm64.AppImage"],
        ("linux", _) => &["-linux-x86_64.AppImage", ".AppImage"],
        _ => &[],
    };
    for suffix in suffixes {
        for asset in assets {
            let Some(name) = asset.get("name").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let Some(url) = asset
                .get("browser_download_url")
                .and_then(serde_json::Value::as_str)
            else {
                continue;
            };
            if name.ends_with(suffix) && !name.ends_with(".sigstore.json") {
                return Some((name.to_owned(), url.to_owned()));
            }
        }
    }
    None
}

fn find_checksums_asset_url(assets: &[serde_json::Value]) -> Option<String> {
    assets.iter().find_map(|asset| {
        let name = asset.get("name").and_then(serde_json::Value::as_str)?;
        if name == "SHA256SUMS" {
            asset
                .get("browser_download_url")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned)
        } else {
            None
        }
    })
}

/// Extract the expected lowercase SHA-256 hex digest for `asset_name` from a `SHA256SUMS` manifest.
pub fn parse_sha256_for_asset(sums_text: &str, asset_name: &str) -> Option<String> {
    for line in sums_text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(raw_path) = parts.next() else {
            continue;
        };
        let cleaned = raw_path
            .trim_start_matches('*')
            .trim_start_matches("./")
            .rsplit('/')
            .next()
            .unwrap_or(raw_path);
        if cleaned == asset_name && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

struct EvaluatedGithubRelease {
    result: DesktopUpdateCheckResult,
    download_info: Option<GithubReleaseDownloadInfo>,
}

fn evaluate_github_releases_with_assets(
    payload: &serde_json::Value,
    current_version: &str,
    track: &str,
) -> EvaluatedGithubRelease {
    let allow_prerelease = track.eq_ignore_ascii_case("beta");
    let current_parsed = parse_semver_lenient(current_version);
    type Candidate = (
        semver::Version,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<(String, String)>,
        Option<String>,
    );
    let mut best_desktop: Option<Candidate> = None;
    let mut best_any: Option<Candidate> = None;

    let mut consider = |obj: &serde_json::Map<String, serde_json::Value>| {
        if obj.get("draft").and_then(serde_json::Value::as_bool) == Some(true) {
            return;
        }
        let is_prerelease = obj
            .get("prerelease")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let Some(tag) = obj.get("tag_name").and_then(serde_json::Value::as_str) else {
            return;
        };
        let is_desktop_tag = tag.starts_with("desktop-v") || tag.starts_with("desktop-V");
        let Some(parsed) = parse_semver_lenient(tag) else {
            return;
        };
        if !allow_prerelease && (is_prerelease || !parsed.pre.is_empty()) {
            return;
        }
        let make_entry = || -> Candidate {
            let ver_str = parsed.to_string();
            let pub_date = obj
                .get("published_at")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned);
            let body = obj
                .get("body")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let html_url = obj
                .get("html_url")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned);
            let assets = obj
                .get("assets")
                .and_then(serde_json::Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let platform_asset = select_platform_installer_asset_for(
                assets,
                std::env::consts::OS,
                std::env::consts::ARCH,
            );
            let checksums_url = find_checksums_asset_url(assets);
            (
                parsed.clone(),
                ver_str,
                pub_date,
                body,
                html_url,
                platform_asset,
                checksums_url,
            )
        };
        if is_desktop_tag {
            if best_desktop
                .as_ref()
                .is_none_or(|(b, _, _, _, _, _, _)| parsed > *b)
            {
                best_desktop = Some(make_entry());
            }
        } else if best_any
            .as_ref()
            .is_none_or(|(b, _, _, _, _, _, _)| parsed > *b)
        {
            best_any = Some(make_entry());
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

    let best = best_desktop.or(best_any);

    if let Some((best_ver, best_str, pub_date, body, html_url, platform_asset, checksums_url)) =
        best
    {
        let is_newer = current_parsed
            .as_ref()
            .map(|cur| best_ver > *cur)
            .unwrap_or(true);
        if is_newer {
            let (notes, notes_truncated) = match body.as_deref() {
                Some(raw) => {
                    let (capped, trunc) = cap_release_notes(raw);
                    (Some(capped), trunc)
                }
                None => (None, false),
            };
            let (asset_name, asset_url) = match platform_asset {
                Some((n, u)) => (Some(n), Some(u)),
                None => (None, None),
            };
            let download_info = GithubReleaseDownloadInfo {
                version: best_str.clone(),
                track: track.to_owned(),
                release_url: html_url.clone(),
                asset_name,
                asset_url: asset_url.clone(),
                checksums_url,
            };
            return EvaluatedGithubRelease {
                result: DesktopUpdateCheckResult {
                    current_version: current_version.to_owned(),
                    track: track.to_owned(),
                    available: true,
                    version: Some(best_str),
                    pub_date,
                    notes,
                    notes_truncated,
                    failure_kind: None,
                    error_message: None,
                    release_url: html_url,
                    download_url: asset_url,
                },
                download_info: Some(download_info),
            };
        }
    }

    EvaluatedGithubRelease {
        result: DesktopUpdateCheckResult {
            current_version: current_version.to_owned(),
            track: track.to_owned(),
            available: false,
            version: None,
            pub_date: None,
            notes: None,
            notes_truncated: false,
            failure_kind: None,
            error_message: None,
            release_url: None,
            download_url: None,
        },
        download_info: None,
    }
}

/// Evaluate a GitHub Releases API JSON payload (`/releases/latest` or `/releases?per_page=10`)
/// against `current_version` and `track` (`stable` or `beta`).
/// Prefers `desktop-v*` releases when present and falls back to unified `v*` releases.
pub fn evaluate_github_releases_payload(
    payload: &serde_json::Value,
    current_version: &str,
    track: &str,
) -> DesktopUpdateCheckResult {
    evaluate_github_releases_with_assets(payload, current_version, track).result
}

fn has_configured_updater_pubkey(app: &AppHandle) -> bool {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|v| v.get("pubkey"))
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
}

async fn check_github_releases_fallback(
    current_version: &str,
    track: &str,
) -> Result<EvaluatedGithubRelease, (DesktopUpdateFailureKind, String)> {
    let repo = std::env::var("BOTSEAT_REPOSITORY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_REPOSITORY.to_owned());
    let url = if let Ok(custom) = std::env::var("BOTSEAT_UPDATE_MANIFEST_URL")
        && !custom.trim().is_empty()
    {
        custom.trim().to_owned()
    } else if track.eq_ignore_ascii_case("beta") {
        format!("https://api.github.com/repos/{repo}/releases?per_page=10")
    } else {
        format!("https://api.github.com/repos/{repo}/releases/latest")
    };

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent(format!("botseat-desktop/{current_version}"))
        .build()
        .map_err(|e| (DesktopUpdateFailureKind::ServiceUnavailable, e.to_string()))?;

    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| (DesktopUpdateFailureKind::ServiceUnavailable, e.to_string()))?;

    if !resp.status().is_success() {
        return Err((
            DesktopUpdateFailureKind::FeedHttpStatus,
            format!("GitHub releases API returned HTTP {}", resp.status()),
        ));
    }

    let payload: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| (DesktopUpdateFailureKind::FeedMalformed, e.to_string()))?;

    Ok(evaluate_github_releases_with_assets(
        &payload,
        current_version,
        track,
    ))
}

async fn download_github_release_installer(
    app: &AppHandle,
    state: &DesktopUpdaterState,
    info: &GithubReleaseDownloadInfo,
    current_version: &str,
) -> DesktopResult<PathBuf> {
    let Some(asset_url) = info.asset_url.as_deref() else {
        return Err(DesktopError::new(
            "UPDATER_ASSET_MISSING",
            "No installer asset for this platform was found on the GitHub release.",
        ));
    };
    let Some(asset_name) = info.asset_name.as_deref() else {
        return Err(DesktopError::new(
            "UPDATER_ASSET_MISSING",
            "Installer asset filename missing on the GitHub release.",
        ));
    };

    let safe_version: String = info
        .version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dir = std::env::temp_dir()
        .join("botseat-updates")
        .join(safe_version);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| DesktopError::new("UPDATER_DOWNLOAD_FAILED", e.to_string()))?;
    let final_path = dir.join(asset_name);
    let part_path = dir.join(format!("{asset_name}.part"));

    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .user_agent(format!("botseat-desktop/{current_version}"))
        .build()
        .map_err(|e| DesktopError::new("UPDATER_DOWNLOAD_FAILED", e.to_string()))?;

    let resp = client
        .get(asset_url)
        .send()
        .await
        .map_err(|e| DesktopError::new("UPDATER_DOWNLOAD_FAILED", e.to_string()))?;
    if !resp.status().is_success() {
        return Err(DesktopError::new(
            "UPDATER_DOWNLOAD_FAILED",
            format!("Installer download failed with HTTP {}", resp.status()),
        ));
    }

    let total_bytes = resp.content_length();
    let mut file = tokio::fs::File::create(&part_path)
        .await
        .map_err(|e| DesktopError::new("UPDATER_DOWNLOAD_FAILED", e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut downloaded = 0u64;
    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk =
            chunk_res.map_err(|e| DesktopError::new("UPDATER_DOWNLOAD_FAILED", e.to_string()))?;
        file.write_all(&chunk)
            .await
            .map_err(|e| DesktopError::new("UPDATER_DOWNLOAD_FAILED", e.to_string()))?;
        hasher.update(&chunk);
        downloaded += chunk.len() as u64;
        emit_update_changed(
            app,
            DesktopUpdateChangedEvent {
                phase: "downloading".to_string(),
                version: Some(info.version.clone()),
                downloaded_bytes: downloaded,
                total_bytes,
                failure_kind: None,
                error_message: None,
            },
        );
    }
    file.flush()
        .await
        .map_err(|e| DesktopError::new("UPDATER_DOWNLOAD_FAILED", e.to_string()))?;
    drop(file);

    // Verify SHA-256 against SHA256SUMS when published on the release.
    if let Some(sums_url) = info.checksums_url.as_deref() {
        let sums_resp = client
            .get(sums_url)
            .send()
            .await
            .map_err(|e| DesktopError::new("UPDATER_DOWNLOAD_FAILED", e.to_string()))?;
        if sums_resp.status().is_success() {
            let sums_text = sums_resp
                .text()
                .await
                .map_err(|e| DesktopError::new("UPDATER_DOWNLOAD_FAILED", e.to_string()))?;
            if let Some(expected) = parse_sha256_for_asset(&sums_text, asset_name) {
                let actual = hex::encode(hasher.finalize());
                if actual != expected {
                    let _ = tokio::fs::remove_file(&part_path).await;
                    return Err(DesktopError::new(
                        "UPDATER_CHECKSUM_MISMATCH",
                        format!(
                            "SHA-256 verification failed for {asset_name}: expected {expected}, got {actual}"
                        ),
                    ));
                }
            }
        }
    }

    if final_path.exists() {
        let _ = tokio::fs::remove_file(&final_path).await;
    }
    tokio::fs::rename(&part_path, &final_path)
        .await
        .map_err(|e| DesktopError::new("UPDATER_DOWNLOAD_FAILED", e.to_string()))?;

    #[cfg(unix)]
    if asset_name.ends_with(".AppImage") {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&final_path, std::fs::Permissions::from_mode(0o755));
    }

    state.set_downloaded_installer(info.version.clone(), final_path.clone());
    emit_update_changed(
        app,
        DesktopUpdateChangedEvent {
            phase: "ready-to-install".to_string(),
            version: Some(info.version.clone()),
            downloaded_bytes: downloaded,
            total_bytes,
            failure_kind: None,
            error_message: None,
        },
    );
    Ok(final_path)
}

fn open_external_url_fallback(url: &str) -> DesktopResult<()> {
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    let status = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let status = std::process::Command::new("xdg-open").arg(url).spawn();

    status
        .map(|_| ())
        .map_err(|e| DesktopError::new("UPDATER_INSTALL_FAILED", e.to_string()))
}

fn launch_downloaded_installer(app: &AppHandle, path: &std::path::Path) -> DesktopResult<()> {
    #[cfg(target_os = "windows")]
    {
        if let Some(tray) = app.try_state::<TrayController>() {
            tray.mark_quitting();
        }
        if let Err(err) = std::process::Command::new(path).spawn() {
            if let Some(tray) = app.try_state::<TrayController>() {
                tray.clear_quitting();
            }
            return Err(DesktopError::new("UPDATER_INSTALL_FAILED", err.to_string()));
        }
        app.exit(0);
    }

    #[cfg(target_os = "macos")]
    {
        let _ = app;
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|e| DesktopError::new("UPDATER_INSTALL_FAILED", e.to_string()))?;
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = app;
        let launched = std::process::Command::new(path).spawn();
        if launched.is_err() {
            let target = path.parent().unwrap_or(path);
            std::process::Command::new("xdg-open")
                .arg(target)
                .spawn()
                .map_err(|e| DesktopError::new("UPDATER_INSTALL_FAILED", e.to_string()))?;
        }
    }

    Ok(())
}

/// Truncates Markdown release notes strictly at 64,000 Unicode scalar values.
pub fn cap_release_notes(raw: &str) -> (String, bool) {
    let normalized = raw.replace("\r\n", "\n");
    let char_count = normalized.chars().count();
    if char_count <= MAX_RELEASE_NOTES_CHARS {
        return (normalized, false);
    }
    let keep = MAX_RELEASE_NOTES_CHARS.saturating_sub(TRUNCATION_NOTICE.chars().count());
    let mut truncated: String = normalized.chars().take(keep).collect();
    truncated.push_str(TRUNCATION_NOTICE);
    (truncated, true)
}

/// Maps `tauri_plugin_updater::Error` variants directly (and fallback messages) into
/// Spec 012 §5.1 deterministic `DesktopUpdateFailureKind` categories.
pub fn classify_tauri_updater_error(err: &tauri_plugin_updater::Error) -> DesktopUpdateFailureKind {
    use tauri_plugin_updater::Error as E;
    match err {
        E::Minisign(_) | E::Base64(_) | E::SignatureUtf8(_) => {
            DesktopUpdateFailureKind::SignatureInvalid
        }
        E::Serialization(_) | E::Semver(_) | E::FormatDate | E::ReleaseNotFound => {
            DesktopUpdateFailureKind::FeedMalformed
        }
        E::Reqwest(req_err) => {
            if req_err.status().is_some() {
                DesktopUpdateFailureKind::FeedHttpStatus
            } else {
                DesktopUpdateFailureKind::ServiceUnavailable
            }
        }
        E::UnsupportedOs
        | E::UnsupportedArch
        | E::TargetNotFound(_)
        | E::BinaryNotFoundInArchive => DesktopUpdateFailureKind::ApplyUnsupported,
        E::Io(_) | E::TempDirNotFound | E::DebInstallFailed => {
            DesktopUpdateFailureKind::DownloadFailed
        }
        _ => classify_updater_error_message(&err.to_string()),
    }
}

pub fn classify_updater_error_message(message: &str) -> DesktopUpdateFailureKind {
    let lower = message.to_ascii_lowercase();
    if lower.contains("signature")
        || lower.contains("verify")
        || lower.contains("pubkey")
        || lower.contains("minisign")
    {
        DesktopUpdateFailureKind::SignatureInvalid
    } else if lower.contains("status")
        || lower.contains("404")
        || lower.contains("500")
        || lower.contains("502")
        || lower.contains("503")
    {
        DesktopUpdateFailureKind::FeedHttpStatus
    } else if lower.contains("json")
        || lower.contains("malformed")
        || lower.contains("parse")
        || lower.contains("semver")
    {
        DesktopUpdateFailureKind::FeedMalformed
    } else if lower.contains("unsupported")
        || lower.contains("platform")
        || lower.contains("readonly")
        || lower.contains("permission")
    {
        DesktopUpdateFailureKind::ApplyUnsupported
    } else if lower.contains("download") || lower.contains("io error") {
        DesktopUpdateFailureKind::DownloadFailed
    } else if lower.contains("timeout")
        || lower.contains("dns")
        || lower.contains("connect")
        || lower.contains("network")
        || lower.contains("tls")
        || lower.contains("no endpoints")
        || lower.contains("not configured")
    {
        DesktopUpdateFailureKind::ServiceUnavailable
    } else {
        DesktopUpdateFailureKind::Unknown
    }
}

fn emit_update_changed(app: &AppHandle, event: DesktopUpdateChangedEvent) {
    let _ = app.emit_to(MAIN_WINDOW_LABEL, DESKTOP_UPDATE_CHANGED_EVENT, event);
}

#[tauri::command]
pub async fn desktop_update_status(
    window: WebviewWindow,
    app: AppHandle,
    prefs: State<'_, PrefsStore>,
    state: State<'_, DesktopUpdaterState>,
) -> DesktopResult<DesktopUpdateStatus> {
    ensure_main_window(&window, "desktop_update_status")?;
    let current_version = app.package_info().version.to_string();
    let track = prefs.get().update_track;
    let endpoint = resolve_track_endpoint(&track);
    // Both signed Tauri feeds and GitHub Releases builds support in-app check/download/install.
    let configured = true;
    Ok(DesktopUpdateStatus {
        current_version,
        track,
        configured,
        endpoint: endpoint.map(|u| u.to_string()),
        downloaded_version: state.downloaded_version(),
    })
}

#[tauri::command]
pub async fn desktop_update_set_track(
    window: WebviewWindow,
    prefs: State<'_, PrefsStore>,
    track: String,
) -> DesktopResult<String> {
    ensure_main_window(&window, "desktop_update_set_track")?;
    let valid = validate_update_track(&track)?;
    let updated = prefs.update(DesktopPrefsPatch {
        update_track: Some(valid),
        ..Default::default()
    })?;
    Ok(updated.update_track)
}

#[tauri::command]
pub async fn desktop_update_release_notes(
    window: WebviewWindow,
    state: State<'_, DesktopUpdaterState>,
    version: Option<String>,
) -> DesktopResult<Option<serde_json::Value>> {
    ensure_main_window(&window, "desktop_update_release_notes")?;
    Ok(state
        .get_notes(version.as_deref())
        .map(|(v, notes, trunc)| {
            serde_json::json!({
                "version": v,
                "notes": notes,
                "notesTruncated": trunc,
            })
        }))
}

#[tauri::command]
pub async fn desktop_update_check(
    window: WebviewWindow,
    app: AppHandle,
    prefs: State<'_, PrefsStore>,
    state: State<'_, DesktopUpdaterState>,
    track_override: Option<String>,
) -> DesktopResult<DesktopUpdateCheckResult> {
    ensure_main_window(&window, "desktop_update_check")?;
    let current_version = app.package_info().version.to_string();
    let track = match track_override {
        Some(t) => validate_update_track(&t)?,
        None => prefs.get().update_track,
    };

    emit_update_changed(
        &app,
        DesktopUpdateChangedEvent {
            phase: "checking".to_string(),
            version: None,
            downloaded_bytes: 0,
            total_bytes: None,
            failure_kind: None,
            error_message: None,
        },
    );

    // Non-feed / unsigned builds (empty updater pubkey) check GitHub Releases directly,
    // honoring `stable` (/releases/latest) vs `beta` (/releases?per_page=10).
    if !has_configured_updater_pubkey(&app) {
        return match check_github_releases_fallback(&current_version, &track).await {
            Ok(evaluated) => {
                let result = evaluated.result;
                state.set_github_release(evaluated.download_info);
                if let (Some(ver), Some(notes)) = (&result.version, &result.notes) {
                    state.set_notes(ver.clone(), notes.clone(), result.notes_truncated);
                }
                emit_update_changed(
                    &app,
                    DesktopUpdateChangedEvent {
                        phase: if result.available {
                            "available".to_string()
                        } else {
                            "up-to-date".to_string()
                        },
                        version: result.version.clone(),
                        downloaded_bytes: 0,
                        total_bytes: None,
                        failure_kind: None,
                        error_message: None,
                    },
                );
                Ok(result)
            }
            Err((kind, msg)) => {
                emit_update_changed(
                    &app,
                    DesktopUpdateChangedEvent {
                        phase: "error".to_string(),
                        version: None,
                        downloaded_bytes: 0,
                        total_bytes: None,
                        failure_kind: Some(kind),
                        error_message: Some(msg.clone()),
                    },
                );
                Ok(DesktopUpdateCheckResult {
                    current_version,
                    track,
                    available: false,
                    version: None,
                    pub_date: None,
                    notes: None,
                    notes_truncated: false,
                    failure_kind: Some(kind),
                    error_message: Some(msg),
                    release_url: None,
                    download_url: None,
                })
            }
        };
    }

    let builder_res = match resolve_track_endpoint(&track) {
        Some(endpoint) => app.updater_builder().endpoints(vec![endpoint]),
        None => Ok(app.updater_builder()),
    };

    let updater = match builder_res.and_then(|b| b.build()) {
        Ok(u) => u,
        Err(err) => {
            let kind = classify_tauri_updater_error(&err);
            let msg = err.to_string();
            emit_update_changed(
                &app,
                DesktopUpdateChangedEvent {
                    phase: "error".to_string(),
                    version: None,
                    downloaded_bytes: 0,
                    total_bytes: None,
                    failure_kind: Some(kind),
                    error_message: Some(msg.clone()),
                },
            );
            return Ok(DesktopUpdateCheckResult {
                current_version,
                track,
                available: false,
                version: None,
                pub_date: None,
                notes: None,
                notes_truncated: false,
                failure_kind: Some(kind),
                error_message: Some(msg),
                release_url: None,
                download_url: None,
            });
        }
    };

    match updater.check().await {
        Ok(Some(update)) => {
            let (notes, truncated) = match update.body.as_deref() {
                Some(raw) => {
                    let (capped, was_truncated) = cap_release_notes(raw);
                    state.set_notes(update.version.clone(), capped.clone(), was_truncated);
                    (Some(capped), was_truncated)
                }
                None => (None, false),
            };
            emit_update_changed(
                &app,
                DesktopUpdateChangedEvent {
                    phase: "available".to_string(),
                    version: Some(update.version.clone()),
                    downloaded_bytes: 0,
                    total_bytes: None,
                    failure_kind: None,
                    error_message: None,
                },
            );
            Ok(DesktopUpdateCheckResult {
                current_version,
                track,
                available: true,
                version: Some(update.version.clone()),
                pub_date: update.date.map(|d| d.to_string()),
                notes,
                notes_truncated: truncated,
                failure_kind: None,
                error_message: None,
                release_url: None,
                download_url: None,
            })
        }
        Ok(None) => {
            emit_update_changed(
                &app,
                DesktopUpdateChangedEvent {
                    phase: "up-to-date".to_string(),
                    version: None,
                    downloaded_bytes: 0,
                    total_bytes: None,
                    failure_kind: None,
                    error_message: None,
                },
            );
            Ok(DesktopUpdateCheckResult {
                current_version,
                track,
                available: false,
                version: None,
                pub_date: None,
                notes: None,
                notes_truncated: false,
                failure_kind: None,
                error_message: None,
                release_url: None,
                download_url: None,
            })
        }
        Err(err) => {
            let kind = classify_tauri_updater_error(&err);
            let msg = err.to_string();
            emit_update_changed(
                &app,
                DesktopUpdateChangedEvent {
                    phase: "error".to_string(),
                    version: None,
                    downloaded_bytes: 0,
                    total_bytes: None,
                    failure_kind: Some(kind),
                    error_message: Some(msg.clone()),
                },
            );
            Ok(DesktopUpdateCheckResult {
                current_version,
                track,
                available: false,
                version: None,
                pub_date: None,
                notes: None,
                notes_truncated: false,
                failure_kind: Some(kind),
                error_message: Some(msg),
                release_url: None,
                download_url: None,
            })
        }
    }
}

#[tauri::command]
pub async fn desktop_update_download(
    window: WebviewWindow,
    app: AppHandle,
    prefs: State<'_, PrefsStore>,
    state: State<'_, DesktopUpdaterState>,
    track_override: Option<String>,
) -> DesktopResult<Option<String>> {
    ensure_main_window(&window, "desktop_update_download")?;
    let current_version = app.package_info().version.to_string();
    let track = match track_override {
        Some(t) => validate_update_track(&t)?,
        None => prefs.get().update_track,
    };

    if !has_configured_updater_pubkey(&app) {
        let info = match state.get_github_release(&track) {
            Some(cached) => cached,
            None => {
                let evaluated = check_github_releases_fallback(&current_version, &track)
                    .await
                    .map_err(|(_, msg)| DesktopError::new("UPDATER_ERROR", msg))?;
                let Some(found) = evaluated.download_info else {
                    return Ok(None);
                };
                state.set_github_release(Some(found.clone()));
                found
            }
        };
        let _ = download_github_release_installer(&app, &state, &info, &current_version).await?;
        return Ok(Some(info.version));
    }

    let builder = match resolve_track_endpoint(&track) {
        Some(endpoint) => app
            .updater_builder()
            .endpoints(vec![endpoint])
            .map_err(|e| DesktopError::internal(format!("Updater endpoint config error: {e}")))?,
        None => app.updater_builder(),
    };
    let updater = builder
        .build()
        .map_err(|e| DesktopError::new("UPDATER_ERROR", e.to_string()))?;

    let Some(update) = updater
        .check()
        .await
        .map_err(|e| DesktopError::new("UPDATER_ERROR", e.to_string()))?
    else {
        return Ok(None);
    };

    let version = update.version.clone();
    let app_prog = app.clone();
    let ver_prog = version.clone();
    let mut acc = 0u64;
    let bytes = update
        .download(
            move |chunk_len, content_len| {
                acc += chunk_len as u64;
                emit_update_changed(
                    &app_prog,
                    DesktopUpdateChangedEvent {
                        phase: "downloading".to_string(),
                        version: Some(ver_prog.clone()),
                        downloaded_bytes: acc,
                        total_bytes: content_len,
                        failure_kind: None,
                        error_message: None,
                    },
                );
            },
            || {},
        )
        .await
        .map_err(|e| DesktopError::new("UPDATER_DOWNLOAD_FAILED", e.to_string()))?;

    state.set_downloaded(version.clone(), bytes);
    emit_update_changed(
        &app,
        DesktopUpdateChangedEvent {
            phase: "ready-to-install".to_string(),
            version: Some(version.clone()),
            downloaded_bytes: 0,
            total_bytes: None,
            failure_kind: None,
            error_message: None,
        },
    );
    Ok(Some(version))
}

#[tauri::command]
pub async fn desktop_update_install(
    window: WebviewWindow,
    app: AppHandle,
    prefs: State<'_, PrefsStore>,
    state: State<'_, DesktopUpdaterState>,
    track_override: Option<String>,
) -> DesktopResult<bool> {
    ensure_main_window(&window, "desktop_update_install")?;
    let current_version = app.package_info().version.to_string();
    let track = match track_override {
        Some(t) => validate_update_track(&t)?,
        None => prefs.get().update_track,
    };

    if !has_configured_updater_pubkey(&app) {
        let info = match state.get_github_release(&track) {
            Some(cached) => cached,
            None => {
                let evaluated = check_github_releases_fallback(&current_version, &track)
                    .await
                    .map_err(|(_, msg)| DesktopError::new("UPDATER_ERROR", msg))?;
                let Some(found) = evaluated.download_info else {
                    return Ok(false);
                };
                state.set_github_release(Some(found.clone()));
                found
            }
        };
        if info.asset_url.is_none() {
            if let Some(release_url) = info.release_url.as_deref() {
                open_external_url_fallback(release_url)?;
                return Ok(true);
            }
            return Err(DesktopError::new(
                "UPDATER_ASSET_MISSING",
                "No installer asset or release page URL was found for this update.",
            ));
        }
        let installer_path = match state.get_downloaded_installer(&info.version) {
            Some(existing) => existing,
            None => {
                download_github_release_installer(&app, &state, &info, &current_version).await?
            }
        };
        launch_downloaded_installer(&app, &installer_path)?;
        return Ok(true);
    }

    let builder = match resolve_track_endpoint(&track) {
        Some(endpoint) => app
            .updater_builder()
            .endpoints(vec![endpoint])
            .map_err(|e| DesktopError::internal(format!("Updater endpoint config error: {e}")))?,
        None => app.updater_builder(),
    };
    let updater = builder
        .build()
        .map_err(|e| DesktopError::new("UPDATER_ERROR", e.to_string()))?;

    let Some(update) = updater
        .check()
        .await
        .map_err(|e| DesktopError::new("UPDATER_ERROR", e.to_string()))?
    else {
        return Ok(false);
    };

    // Mark quitting before native installer restarts; ALWAYS clear on failure so close-to-tray recovers!
    if let Some(tray) = app.try_state::<TrayController>() {
        tray.mark_quitting();
    }

    let install_res = if let Some(cached) = state.take_downloaded(&update.version) {
        update.install(cached)
    } else {
        update.download_and_install(|_, _| {}, || {}).await
    };

    if let Err(err) = install_res {
        if let Some(tray) = app.try_state::<TrayController>() {
            tray.clear_quitting();
        }
        return Err(DesktopError::new("UPDATER_INSTALL_FAILED", err.to_string()));
    }

    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_all_spec_updater_failure_kinds() {
        assert_eq!(
            classify_updater_error_message("minisign signature verification failed"),
            DesktopUpdateFailureKind::SignatureInvalid
        );
        assert_eq!(
            classify_updater_error_message("HTTP status 503 from update feed"),
            DesktopUpdateFailureKind::FeedHttpStatus
        );
        assert_eq!(
            classify_updater_error_message("failed to parse update JSON semver"),
            DesktopUpdateFailureKind::FeedMalformed
        );
        assert_eq!(
            classify_updater_error_message("unsupported platform target"),
            DesktopUpdateFailureKind::ApplyUnsupported
        );
        assert_eq!(
            classify_updater_error_message("download stream io error"),
            DesktopUpdateFailureKind::DownloadFailed
        );
        assert_eq!(
            classify_updater_error_message("dns timeout connecting to release server"),
            DesktopUpdateFailureKind::ServiceUnavailable
        );
        assert_eq!(
            classify_updater_error_message("unexpected state 42"),
            DesktopUpdateFailureKind::Unknown
        );
    }

    #[test]
    fn truncates_release_notes_at_64000_chars_safely_with_cjk() {
        let short = "## v0.2.0\n- 修复若干问题";
        let (out, truncated) = cap_release_notes(short);
        assert!(!truncated);
        assert_eq!(out, short);

        let oversized = "更".repeat(70_000);
        let (capped, was_truncated) = cap_release_notes(&oversized);
        assert!(was_truncated);
        assert!(capped.chars().count() <= MAX_RELEASE_NOTES_CHARS);
        assert!(capped.ends_with(TRUNCATION_NOTICE));
    }

    #[test]
    fn validates_stable_and_beta_tracks_only() {
        assert_eq!(validate_update_track("stable").unwrap(), "stable");
        assert_eq!(validate_update_track("BETA").unwrap(), "beta");
        assert!(validate_update_track("nightly").is_err());
    }

    #[test]
    fn evaluates_github_releases_for_stable_and_beta_tracks() {
        let releases = serde_json::json!([
            {
                "tag_name": "v0.1.0-beta.2",
                "draft": false,
                "prerelease": true,
                "published_at": "2026-12-26T00:00:00Z",
                "body": "## Beta 2\n- Improved updater"
            },
            {
                "tag_name": "v0.1.0-beta.1",
                "draft": false,
                "prerelease": true,
                "published_at": "2026-12-25T00:00:00Z",
                "body": "Initial beta"
            }
        ]);

        let beta = evaluate_github_releases_payload(&releases, "0.1.0-beta.1", "beta");
        assert!(beta.available);
        assert_eq!(beta.version.as_deref(), Some("0.1.0-beta.2"));
        assert!(beta.notes.as_deref().unwrap().contains("Improved updater"));

        let stable = evaluate_github_releases_payload(&releases, "0.1.0-beta.1", "stable");
        assert!(!stable.available);
        assert!(stable.version.is_none());

        let stable_release = serde_json::json!({
            "tag_name": "v0.1.0",
            "draft": false,
            "prerelease": false,
            "published_at": "2026-12-27T00:00:00Z",
            "body": "GA release"
        });
        let promoted = evaluate_github_releases_payload(&stable_release, "0.1.0-beta.1", "stable");
        assert!(promoted.available);
        assert_eq!(promoted.version.as_deref(), Some("0.1.0"));
    }

    #[test]
    fn selects_platform_installer_asset_and_parses_sha256sums() {
        let assets = vec![
            serde_json::json!({
                "name": "BotSeat-0.1.0-beta.5-win-x86_64-setup.exe",
                "browser_download_url": "https://example.test/win-setup.exe"
            }),
            serde_json::json!({
                "name": "BotSeat-0.1.0-beta.5-mac-arm64.dmg",
                "browser_download_url": "https://example.test/mac-arm64.dmg"
            }),
            serde_json::json!({
                "name": "BotSeat-0.1.0-beta.5-linux-x86_64.AppImage",
                "browser_download_url": "https://example.test/linux.AppImage"
            }),
            serde_json::json!({
                "name": "SHA256SUMS",
                "browser_download_url": "https://example.test/SHA256SUMS"
            }),
        ];
        assert_eq!(
            select_platform_installer_asset_for(&assets, "windows", "x86_64"),
            Some((
                "BotSeat-0.1.0-beta.5-win-x86_64-setup.exe".to_owned(),
                "https://example.test/win-setup.exe".to_owned()
            ))
        );
        assert_eq!(
            select_platform_installer_asset_for(&assets, "macos", "aarch64"),
            Some((
                "BotSeat-0.1.0-beta.5-mac-arm64.dmg".to_owned(),
                "https://example.test/mac-arm64.dmg".to_owned()
            ))
        );
        assert_eq!(
            select_platform_installer_asset_for(&assets, "linux", "x86_64"),
            Some((
                "BotSeat-0.1.0-beta.5-linux-x86_64.AppImage".to_owned(),
                "https://example.test/linux.AppImage".to_owned()
            ))
        );
        assert_eq!(
            find_checksums_asset_url(&assets).as_deref(),
            Some("https://example.test/SHA256SUMS")
        );

        let sha = "a".repeat(64);
        let sums = format!("{sha}  *./BotSeat-0.1.0-beta.5-win-x86_64-setup.exe\n");
        assert_eq!(
            parse_sha256_for_asset(&sums, "BotSeat-0.1.0-beta.5-win-x86_64-setup.exe").as_deref(),
            Some(sha.as_str())
        );
    }
}
