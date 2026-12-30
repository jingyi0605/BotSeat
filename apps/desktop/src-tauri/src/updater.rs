use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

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
const DEFAULT_GITHUB_REPOSITORY: &str = "jingyi0605/BotSeat";
/// Delay before the first background check so launch work is not competing with it.
pub const AUTO_CHECK_INITIAL_DELAY: Duration = Duration::from_secs(15);
/// A background check runs when the last successful check is older than this.
pub const AUTO_CHECK_INTERVAL_MS: i64 = 6 * 60 * 60 * 1000;
/// How often the background loop wakes to evaluate whether a check is due. Using a
/// short poll against wall-clock time keeps the schedule correct across system sleep.
const AUTO_CHECK_POLL: Duration = Duration::from_secs(30 * 60);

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
    /// Latest successful check (background or manual), so every view shows the same answer.
    pub last_check: Option<DesktopUpdateCheckResult>,
    /// Unix epoch milliseconds of `last_check`.
    pub last_checked_at: Option<i64>,
    pub snapshot: DesktopUpdateSnapshot,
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
    updater_manifest_url: Option<String>,
}

/// One updater transition. It is folded into [`DesktopUpdateSnapshot`] by
/// [`apply_update_event`]; for `up-to-date` the message field carries the status text.
#[derive(Debug, Clone)]
pub struct DesktopUpdateChangedEvent {
    pub phase: String,
    pub version: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub failure_kind: Option<DesktopUpdateFailureKind>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DesktopUpdateSnapshotStatus {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Downloaded,
    Installing,
    Error,
}

/// The single desktop update state every view renders (sidebar badge, account card,
/// restart dialog, Settings). The whole snapshot is published on each change.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopUpdateSnapshot {
    pub current_version: String,
    pub latest_version: Option<String>,
    pub status: DesktopUpdateSnapshotStatus,
    pub progress: Option<f64>,
    pub message: Option<String>,
    pub failure_kind: Option<DesktopUpdateFailureKind>,
    pub track: String,
}

impl DesktopUpdateSnapshot {
    pub fn idle(current_version: String, track: String) -> Self {
        Self {
            current_version,
            latest_version: None,
            status: DesktopUpdateSnapshotStatus::Idle,
            progress: None,
            message: None,
            failure_kind: None,
            track,
        }
    }
}

pub const MSG_UP_TO_DATE: &str = "You’re up to date";
pub const MSG_NO_PUBLISHED_RELEASE: &str = "No published desktop release is available yet.";
pub const MSG_RESTART_TO_INSTALL: &str = "Restart BotSeat to finish installing the update";
pub const MSG_RESTARTING: &str = "Restarting to install the update";

/// User-facing failure text, matching the wording OutcomeGo's desktop updater reports.
pub fn friendly_failure_message(kind: DesktopUpdateFailureKind, raw: Option<&str>) -> String {
    match kind {
        DesktopUpdateFailureKind::FeedHttpStatus => {
            let status = raw.and_then(|text| {
                text.split(|c: char| !c.is_ascii_digit())
                    .find(|part| part.len() == 3 && matches!(part.as_bytes()[0], b'4' | b'5'))
                    .map(str::to_owned)
            });
            match status {
                Some(code) => {
                    format!("The update service returned HTTP {code}. Try again in a few minutes.")
                }
                None => "The update service returned an HTTP error. Try again in a few minutes."
                    .to_owned(),
            }
        }
        DesktopUpdateFailureKind::ServiceUnavailable => {
            "The update service is currently unreachable. Check your connection and try again."
                .to_owned()
        }
        DesktopUpdateFailureKind::FeedMalformed => {
            "The update service returned invalid release information. Try again later.".to_owned()
        }
        DesktopUpdateFailureKind::SignatureInvalid => {
            "The downloaded update failed signature verification and was not installed.".to_owned()
        }
        DesktopUpdateFailureKind::ApplyUnsupported => {
            "The downloaded update cannot be installed on this platform.".to_owned()
        }
        DesktopUpdateFailureKind::DownloadFailed => {
            "The update could not be downloaded. Try again.".to_owned()
        }
        DesktopUpdateFailureKind::Unknown => "The desktop update failed. Try again.".to_owned(),
    }
}

/// Folds one updater transition into the published snapshot.
pub fn apply_update_event(
    prev: &DesktopUpdateSnapshot,
    event: &DesktopUpdateChangedEvent,
) -> DesktopUpdateSnapshot {
    use DesktopUpdateSnapshotStatus as S;
    let mut next = prev.clone();
    match event.phase.as_str() {
        "checking" => {
            // A check never downgrades a download in progress or one ready to install.
            if !matches!(prev.status, S::Downloading | S::Downloaded | S::Installing) {
                next.status = S::Checking;
                next.progress = None;
                next.message = None;
                next.failure_kind = None;
            }
        }
        "available" => {
            // A finished download for this release stays ready to install.
            let already_downloaded = prev.status == S::Downloaded
                && event.version.is_some()
                && prev.latest_version == event.version;
            if !already_downloaded {
                next.status = S::Available;
                next.latest_version = event.version.clone();
                next.progress = None;
                next.message = None;
            }
            next.failure_kind = None;
        }
        "up-to-date" => {
            next.status = S::UpToDate;
            next.latest_version = event.version.clone();
            next.progress = None;
            next.message = Some(
                event
                    .error_message
                    .clone()
                    .unwrap_or_else(|| MSG_UP_TO_DATE.to_owned()),
            );
            next.failure_kind = None;
        }
        "downloading" => {
            next.status = S::Downloading;
            if event.version.is_some() {
                next.latest_version = event.version.clone();
            }
            let percent = event.total_bytes.filter(|total| *total > 0).map(|total| {
                ((event.downloaded_bytes as f64 / total as f64) * 100.0)
                    .clamp(0.0, 100.0)
                    .round()
            });
            next.progress = percent;
            next.message = percent.map(|p| format!("Downloading {p:.0}%"));
            next.failure_kind = None;
        }
        "ready-to-install" => {
            next.status = S::Downloaded;
            if event.version.is_some() {
                next.latest_version = event.version.clone();
            }
            next.progress = Some(100.0);
            next.message = Some(MSG_RESTART_TO_INSTALL.to_owned());
            next.failure_kind = None;
        }
        "installing" => {
            next.status = S::Installing;
            next.message = Some(MSG_RESTARTING.to_owned());
            next.failure_kind = None;
        }
        "error" => {
            let kind = event
                .failure_kind
                .unwrap_or(DesktopUpdateFailureKind::Unknown);
            next.status = S::Error;
            next.progress = None;
            next.failure_kind = Some(kind);
            next.message = Some(friendly_failure_message(
                kind,
                event.error_message.as_deref(),
            ));
        }
        "cleared" => {
            next.status = S::Idle;
            next.latest_version = None;
            next.progress = None;
            next.message = None;
            next.failure_kind = None;
        }
        _ => {}
    }
    next
}

#[derive(Default)]
pub struct DesktopUpdaterState {
    cached_notes: Mutex<Option<(String, String, bool)>>,
    downloaded_bytes: Mutex<Option<(String, Vec<u8>)>>,
    github_release: Mutex<Option<GithubReleaseDownloadInfo>>,
    resolved_feed_url: Mutex<Option<(String, Url)>>,
    downloaded_installer: Mutex<Option<(String, PathBuf)>>,
    last_check: Mutex<Option<(DesktopUpdateCheckResult, i64)>>,
    operations_in_flight: AtomicUsize,
    snapshot: Mutex<Option<DesktopUpdateSnapshot>>,
    /// Channel the ready-to-install download came from, so installing uses the same release.
    downloaded_track: Mutex<Option<String>>,
}

/// Counts an update operation (check, download, install) for its lifetime so the
/// background scheduler never interleaves a check with user-driven work.
struct InFlightGuard<'a>(&'a AtomicUsize);

impl<'a> InFlightGuard<'a> {
    fn new(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl DesktopUpdaterState {
    /// Stores a check result. Failed checks are ignored so a transient network error
    /// never hides an update that an earlier check already found.
    fn record_check(&self, result: &DesktopUpdateCheckResult, checked_at_ms: i64) {
        if result.failure_kind.is_some() {
            return;
        }
        if let Ok(mut g) = self.last_check.lock() {
            *g = Some((result.clone(), checked_at_ms));
        }
    }

    fn last_check(&self) -> Option<(DesktopUpdateCheckResult, i64)> {
        self.last_check.lock().ok()?.clone()
    }

    fn clear_last_check(&self) {
        if let Ok(mut g) = self.last_check.lock() {
            *g = None;
        }
    }

    fn snapshot(&self, current_version: &str, track: &str) -> DesktopUpdateSnapshot {
        let existing = self.snapshot.lock().ok().and_then(|g| g.clone());
        existing.unwrap_or_else(|| {
            DesktopUpdateSnapshot::idle(current_version.to_owned(), track.to_owned())
        })
    }

    /// Applies `change` to the snapshot under one lock; returns the new snapshot only when
    /// something visible changed.
    fn update_snapshot(
        &self,
        current_version: &str,
        track: &str,
        change: impl FnOnce(&DesktopUpdateSnapshot) -> DesktopUpdateSnapshot,
    ) -> Option<DesktopUpdateSnapshot> {
        let mut g = self.snapshot.lock().ok()?;
        let prev = g.clone().unwrap_or_else(|| {
            DesktopUpdateSnapshot::idle(current_version.to_owned(), track.to_owned())
        });
        let mut next = change(&prev);
        next.current_version = current_version.to_owned();
        next.track = track.to_owned();
        if next == prev && g.is_some() {
            return None;
        }
        *g = Some(next.clone());
        Some(next)
    }

    /// Whether the visible state is mid-flow (OutcomeGo skips scheduled checks then).
    fn snapshot_in_flow(&self) -> bool {
        self.snapshot.lock().ok().is_some_and(|g| {
            g.as_ref().is_some_and(|snap| {
                matches!(
                    snap.status,
                    DesktopUpdateSnapshotStatus::Checking
                        | DesktopUpdateSnapshotStatus::Downloading
                        | DesktopUpdateSnapshotStatus::Downloaded
                        | DesktopUpdateSnapshotStatus::Installing
                )
            })
        })
    }

    fn set_downloaded_track(&self, track: &str) {
        if let Ok(mut g) = self.downloaded_track.lock() {
            *g = Some(track.to_owned());
        }
    }

    fn downloaded_track(&self) -> Option<String> {
        self.downloaded_version()?;
        self.downloaded_track.lock().ok()?.clone()
    }

    fn is_busy(&self) -> bool {
        self.operations_in_flight.load(Ordering::SeqCst) > 0
    }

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

    fn set_resolved_feed_url(&self, track: &str, url: Url) {
        if let Ok(mut g) = self.resolved_feed_url.lock() {
            *g = Some((track.to_owned(), url));
        }
    }

    fn get_resolved_feed_url(&self, track: &str) -> Option<Url> {
        let g = self.resolved_feed_url.lock().ok()?;
        g.as_ref()
            .filter(|(t, _)| t.eq_ignore_ascii_case(track))
            .map(|(_, url)| url.clone())
    }

    fn clear_resolved_feed_url(&self) {
        if let Ok(mut g) = self.resolved_feed_url.lock() {
            *g = None;
        }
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

/// Returns an explicit HTTPS updater feed override from `BOTSEAT_UPDATER_ENDPOINT` when set.
fn resolve_explicit_updater_endpoint(track: &str) -> Option<Url> {
    let template = std::env::var("BOTSEAT_UPDATER_ENDPOINT")
        .ok()
        .filter(|s| !s.trim().is_empty())?;
    let substituted = template.trim().replace("{{track}}", track);
    let url = Url::parse(&substituted).ok()?;
    (url.scheme() == "https").then_some(url)
}

/// Resolves the HTTPS update feed endpoint for the chosen track (`stable` / `beta`).
/// Defaults to GitHub Releases (`latest.json` on latest release for `stable`; releases API for `beta`).
pub fn resolve_track_endpoint(track: &str) -> Option<Url> {
    if let Some(explicit) = resolve_explicit_updater_endpoint(track) {
        return Some(explicit);
    }
    let repo = github_repository();
    let raw = if track.eq_ignore_ascii_case("beta") {
        format!("https://api.github.com/repos/{repo}/releases?per_page=10")
    } else {
        format!("https://github.com/{repo}/releases/latest/download/latest.json")
    };
    Url::parse(&raw).ok()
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

fn find_updater_manifest_asset_url(assets: &[serde_json::Value]) -> Option<String> {
    assets.iter().find_map(|asset| {
        let name = asset.get("name").and_then(serde_json::Value::as_str)?;
        if name == "latest.json" {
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
    /// The channel has no published release at all (GitHub answered 404).
    no_release: bool,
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
            let updater_manifest_url = find_updater_manifest_asset_url(assets);
            (
                parsed.clone(),
                ver_str,
                pub_date,
                body,
                html_url,
                platform_asset,
                checksums_url,
                updater_manifest_url,
            )
        };
        if is_desktop_tag {
            if best_desktop
                .as_ref()
                .is_none_or(|(b, _, _, _, _, _, _, _)| parsed > *b)
            {
                best_desktop = Some(make_entry());
            }
        } else if best_any
            .as_ref()
            .is_none_or(|(b, _, _, _, _, _, _, _)| parsed > *b)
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

    if let Some((
        best_ver,
        best_str,
        pub_date,
        body,
        html_url,
        platform_asset,
        checksums_url,
        updater_manifest_url,
    )) = best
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
                updater_manifest_url,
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
                no_release: false,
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
        no_release: false,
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
    let repo = github_repository();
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

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        // A channel without any published release is up to date, not a failure.
        let mut evaluated =
            evaluate_github_releases_with_assets(&serde_json::Value::Null, current_version, track);
        evaluated.no_release = true;
        return Ok(evaluated);
    }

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

/// Given the running executable path on macOS (e.g.
/// `/Applications/BotSeat.app/Contents/MacOS/botseat-desktop`), returns the enclosing `.app`
/// bundle path when it is eligible for in-place replacement. Rejects non-bundle paths (such as
/// `cargo tauri dev`), mounted DMG volumes (`/Volumes/...`), and Gatekeeper App Translocation
/// read-only paths (`/AppTranslocation/`).
pub fn resolve_macos_replaceable_app_bundle(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return None;
    }
    let app_bundle = contents_dir.parent()?;
    if !app_bundle
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("app"))
    {
        return None;
    }
    let path_str = app_bundle.to_string_lossy();
    if path_str.starts_with("/Volumes/") || path_str.contains("/AppTranslocation/") {
        return None;
    }
    Some(app_bundle.to_path_buf())
}

#[cfg(target_os = "macos")]
fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(
        ".botseat-update-write-probe-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(target_os = "macos")]
struct DmgMountGuard {
    mount_point: PathBuf,
    attached: bool,
}

#[cfg(target_os = "macos")]
impl DmgMountGuard {
    fn detach_now(&mut self) {
        if !self.attached {
            return;
        }
        self.attached = false;
        let ok = std::process::Command::new("hdiutil")
            .args(["detach", "-quiet"])
            .arg(&self.mount_point)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            let _ = std::process::Command::new("hdiutil")
                .args(["detach", "-force", "-quiet"])
                .arg(&self.mount_point)
                .status();
        }
        let _ = std::fs::remove_dir(&self.mount_point);
    }
}

#[cfg(target_os = "macos")]
impl Drop for DmgMountGuard {
    fn drop(&mut self) {
        self.detach_now();
    }
}

#[cfg(target_os = "macos")]
const MACOS_APP_SWAP_SCRIPT: &str = r#"
pid="$1"
target="$2"
staged="$3"
backup="$4"
dmg="$5"
i=0
while kill -0 "$pid" 2>/dev/null; do
  i=$((i + 1))
  if [ "$i" -ge 150 ]; then
    break
  fi
  sleep 0.1
done
rm -rf "$backup"
if mv "$target" "$backup"; then
  if mv "$staged" "$target"; then
    rm -rf "$backup"
    rm -f "$dmg"
    open "$target"
    exit 0
  else
    mv "$backup" "$target" 2>/dev/null || true
    rm -rf "$staged"
    exit 1
  fi
else
  rm -rf "$staged"
  exit 1
fi
"#;

#[cfg(target_os = "macos")]
fn stage_macos_dmg_app_bundle(
    dmg_path: &Path,
    target_app: &Path,
    expected_bundle_id: &str,
) -> DesktopResult<(PathBuf, PathBuf)> {
    let parent_dir = target_app.parent().ok_or_else(|| {
        DesktopError::new(
            "UPDATER_INSTALL_FAILED",
            "Target application bundle has no parent directory.",
        )
    })?;
    let mount_point =
        std::env::temp_dir().join(format!("botseat-dmg-mount-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&mount_point)
        .map_err(|e| DesktopError::new("UPDATER_INSTALL_FAILED", e.to_string()))?;

    let attach_out = std::process::Command::new("hdiutil")
        .args([
            "attach",
            "-nobrowse",
            "-readonly",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(&mount_point)
        .arg(dmg_path)
        .output()
        .map_err(|e| {
            DesktopError::new(
                "UPDATER_INSTALL_FAILED",
                format!("hdiutil attach failed: {e}"),
            )
        })?;

    if !attach_out.status.success() {
        let _ = std::fs::remove_dir(&mount_point);
        let stderr = String::from_utf8_lossy(&attach_out.stderr);
        return Err(DesktopError::new(
            "UPDATER_INSTALL_FAILED",
            format!("Failed to mount update DMG: {}", stderr.trim()),
        ));
    }

    let mut mount_guard = DmgMountGuard {
        mount_point: mount_point.clone(),
        attached: true,
    };

    let target_name = target_app
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("BotSeat.app");

    let mut mounted_app = mount_point.join(target_name);
    if !mounted_app.is_dir() {
        let entries = std::fs::read_dir(&mount_point)
            .map_err(|e| DesktopError::new("UPDATER_INSTALL_FAILED", e.to_string()))?;
        let mut candidates: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && p.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            })
            .collect();
        if candidates.len() != 1 {
            return Err(DesktopError::new(
                "UPDATER_INSTALL_FAILED",
                "Update DMG does not contain a valid application bundle.",
            ));
        }
        mounted_app = candidates.remove(0);
    }

    let info_plist_path = mounted_app.join("Contents").join("Info.plist");
    if !info_plist_path.is_file() {
        return Err(DesktopError::new(
            "UPDATER_INSTALL_FAILED",
            "Mounted update bundle is missing Contents/Info.plist.",
        ));
    }
    let plist_check = std::process::Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleIdentifier"])
        .arg(&info_plist_path)
        .output()
        .map_err(|e| DesktopError::new("UPDATER_INSTALL_FAILED", e.to_string()))?;
    let mounted_bundle_id = String::from_utf8_lossy(&plist_check.stdout)
        .trim()
        .to_owned();
    if !plist_check.status.success() || mounted_bundle_id != expected_bundle_id {
        return Err(DesktopError::new(
            "UPDATER_INSTALL_FAILED",
            format!(
                "Update bundle identifier mismatch: expected {expected_bundle_id}, got {mounted_bundle_id}"
            ),
        ));
    }

    // If the running app has a valid code signature, require the new bundle to verify too.
    let current_signed = std::process::Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(target_app)
        .status()
        .is_ok_and(|s| s.success());
    if current_signed {
        let verify_new = std::process::Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&mounted_app)
            .output()
            .map_err(|e| DesktopError::new("UPDATER_INSTALL_FAILED", e.to_string()))?;
        if !verify_new.status.success() {
            let stderr = String::from_utf8_lossy(&verify_new.stderr);
            return Err(DesktopError::new(
                "UPDATER_INSTALL_FAILED",
                format!(
                    "Downloaded update failed macOS code signature verification: {}",
                    stderr.trim()
                ),
            ));
        }
    }

    let token = uuid::Uuid::new_v4();
    let staged_app = parent_dir.join(format!(".{target_name}.updating-{token}"));
    let backup_app = parent_dir.join(format!(".{target_name}.backup-{token}"));

    let ditto_out = std::process::Command::new("ditto")
        .arg(&mounted_app)
        .arg(&staged_app)
        .output()
        .map_err(|e| DesktopError::new("UPDATER_INSTALL_FAILED", format!("ditto failed: {e}")))?;

    mount_guard.detach_now();

    if !ditto_out.status.success() {
        let _ = std::fs::remove_dir_all(&staged_app);
        let stderr = String::from_utf8_lossy(&ditto_out.stderr);
        return Err(DesktopError::new(
            "UPDATER_INSTALL_FAILED",
            format!(
                "Failed to stage updated application bundle: {}",
                stderr.trim()
            ),
        ));
    }

    Ok((staged_app, backup_app))
}

/// Stages the `.app` from a verified downloaded `.dmg` onto the same filesystem as the running
/// bundle and schedules an atomic swap + relaunch after the current process exits.
///
/// Returns `Ok(true)` when in-place replacement has been scheduled and `app.exit(0)` initiated,
/// or `Ok(false)` when the running binary is not an in-place-replaceable `.app` bundle (e.g.
/// dev builds, `/Volumes/...`, App Translocation, or a non-writable `/Applications` directory)
/// so the caller can fall back to opening the DMG in Finder.
#[cfg(target_os = "macos")]
async fn install_macos_dmg_in_place(app: &AppHandle, dmg_path: &Path) -> DesktopResult<bool> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let current_exe = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::canonicalize(&p).ok().or(Some(p)));
    let Some(target_app) = current_exe
        .as_deref()
        .and_then(resolve_macos_replaceable_app_bundle)
    else {
        return Ok(false);
    };
    let Some(parent_dir) = target_app.parent().map(Path::to_path_buf) else {
        return Ok(false);
    };
    if !is_dir_writable(&parent_dir) {
        return Ok(false);
    }

    let expected_bundle_id = app.config().identifier.clone();
    let dmg_owned = dmg_path.to_path_buf();
    let target_owned = target_app.clone();

    let (staged_app, backup_app) = tokio::task::spawn_blocking(move || {
        stage_macos_dmg_app_bundle(&dmg_owned, &target_owned, &expected_bundle_id)
    })
    .await
    .map_err(|e| DesktopError::new("UPDATER_INSTALL_FAILED", e.to_string()))??;

    let pid = std::process::id().to_string();
    let spawn_res = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(MACOS_APP_SWAP_SCRIPT)
        .arg("--")
        .arg(&pid)
        .arg(&target_app)
        .arg(&staged_app)
        .arg(&backup_app)
        .arg(dmg_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();

    if let Err(err) = spawn_res {
        let _ = std::fs::remove_dir_all(&staged_app);
        return Err(DesktopError::new(
            "UPDATER_INSTALL_FAILED",
            format!("Failed to spawn update relaunch helper: {err}"),
        ));
    }

    if let Some(tray) = app.try_state::<TrayController>() {
        tray.mark_quitting();
    }
    app.exit(0);
    Ok(true)
}

async fn launch_downloaded_installer(app: &AppHandle, path: &std::path::Path) -> DesktopResult<()> {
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
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("dmg"))
            && install_macos_dmg_in_place(app, path).await?
        {
            return Ok(());
        }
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
    publish_snapshot(app, |prev| apply_update_event(prev, &event));
}

fn publish_snapshot(
    app: &AppHandle,
    change: impl FnOnce(&DesktopUpdateSnapshot) -> DesktopUpdateSnapshot,
) {
    let state = app.state::<DesktopUpdaterState>();
    let current_version = app.package_info().version.to_string();
    let track = app.state::<PrefsStore>().get().update_track;
    if let Some(changed) = state.update_snapshot(&current_version, &track, change) {
        let _ = app.emit_to(MAIN_WINDOW_LABEL, DESKTOP_UPDATE_CHANGED_EVENT, changed);
    }
}

/// Emits a check transition only while `track` is still the selected channel, so a
/// check that finishes after a channel switch never overwrites the new channel's state.
fn emit_check_event(app: &AppHandle, track: &str, event: DesktopUpdateChangedEvent) {
    if track.eq_ignore_ascii_case(&app.state::<PrefsStore>().get().update_track) {
        emit_update_changed(app, event);
    }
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
    let snapshot = state.snapshot(&current_version, &track);
    // Both signed Tauri feeds and GitHub Releases builds support in-app check/download/install.
    let configured = true;
    let (last_check, last_checked_at) = match state.last_check() {
        Some((result, at)) => (Some(result), Some(at)),
        None => (None, None),
    };
    Ok(DesktopUpdateStatus {
        current_version,
        track,
        snapshot,
        configured,
        endpoint: endpoint.map(|u| u.to_string()),
        downloaded_version: state.downloaded_version(),
        last_check,
        last_checked_at,
    })
}

#[tauri::command]
pub async fn desktop_update_set_track(
    window: WebviewWindow,
    app: AppHandle,
    prefs: State<'_, PrefsStore>,
    state: State<'_, DesktopUpdaterState>,
    track: String,
) -> DesktopResult<String> {
    ensure_main_window(&window, "desktop_update_set_track")?;
    let valid = validate_update_track(&track)?;
    let previous = prefs.get().update_track;
    let updated = prefs.update(DesktopPrefsPatch {
        update_track: Some(valid),
        ..Default::default()
    })?;
    if previous != updated.update_track {
        // The old answer belongs to the other channel; re-check so the badge follows the switch.
        state.clear_last_check();
        state.clear_resolved_feed_url();
        emit_update_changed(
            &app,
            DesktopUpdateChangedEvent {
                phase: "cleared".to_string(),
                version: None,
                downloaded_bytes: 0,
                total_bytes: None,
                failure_kind: None,
                error_message: None,
            },
        );
        let app = app.clone();
        let track = updated.update_track.clone();
        tauri::async_runtime::spawn(async move {
            check_and_record(&app, track).await;
        });
    }
    Ok(updated.update_track)
}

#[tauri::command]
pub async fn desktop_update_release_notes(
    window: WebviewWindow,
    state: State<'_, DesktopUpdaterState>,
    version: Option<String>,
) -> DesktopResult<Option<serde_json::Value>> {
    ensure_main_window(&window, "desktop_update_release_notes")?;
    let repo = github_repository();
    let release_page = format!("https://github.com/{repo}/releases");
    if let Some((v, notes, trunc)) = state.get_notes(version.as_deref()) {
        return Ok(Some(serde_json::json!({
            "version": v,
            "notes": notes,
            "notesTruncated": trunc,
            "url": format!("{release_page}/tag/v{v}"),
        })));
    }
    let Some(version) = version
        .as_deref()
        .map(|v| v.trim().trim_start_matches(['v', 'V']).to_owned())
        .filter(|v| parse_semver_lenient(v).is_some())
    else {
        return Ok(None);
    };
    // Releases not seen by a check (e.g. a server target) are read from GitHub directly.
    let url = format!("https://api.github.com/repos/{repo}/releases/tags/v{version}");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("BotSeat-Desktop")
        .build()
        .map_err(|e| DesktopError::new("UPDATER_ERROR", e.to_string()))?;
    let resp = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| DesktopError::new("UPDATER_ERROR", e.to_string()))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Some(serde_json::json!({
            "version": version,
            "notes": null,
            "notesTruncated": false,
            "url": release_page,
        })));
    }
    if !resp.status().is_success() {
        return Err(DesktopError::new(
            "UPDATER_ERROR",
            format!("Update service returned {}", resp.status().as_u16()),
        ));
    }
    let payload: serde_json::Value = resp.json().await.map_err(|_| {
        DesktopError::new(
            "UPDATER_ERROR",
            "Update service returned a malformed release manifest",
        )
    })?;
    let body = payload
        .get("body")
        .and_then(serde_json::Value::as_str)
        .map(|b| b.replace("\r\n", "\n").trim().to_owned())
        .filter(|b| !b.is_empty());
    let (notes, truncated) = match body {
        Some(raw) => {
            let (capped, trunc) = cap_release_notes(&raw);
            state.set_notes(version.clone(), capped.clone(), trunc);
            (Some(capped), trunc)
        }
        None => (None, false),
    };
    let page = payload
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .filter(|u| u.starts_with("https://"))
        .map(str::to_owned)
        .unwrap_or(release_page);
    Ok(Some(serde_json::json!({
        "version": version,
        "notes": notes,
        "notesTruncated": truncated,
        "url": page,
    })))
}

fn github_repository() -> String {
    std::env::var("BOTSEAT_REPOSITORY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_REPOSITORY.to_owned())
}

#[tauri::command]
pub async fn desktop_update_check(
    window: WebviewWindow,
    app: AppHandle,
    prefs: State<'_, PrefsStore>,
    track_override: Option<String>,
) -> DesktopResult<DesktopUpdateCheckResult> {
    ensure_main_window(&window, "desktop_update_check")?;
    let track = match track_override {
        Some(t) => validate_update_track(&t)?,
        None => prefs.get().update_track,
    };
    Ok(check_and_record(&app, track).await)
}

/// Runs one update check for `track` and records the outcome in the shared snapshot,
/// emitting `desktop-update:changed` events so the sidebar badge and Settings stay in sync.
pub async fn check_and_record(app: &AppHandle, track: String) -> DesktopUpdateCheckResult {
    let state = app.state::<DesktopUpdaterState>();
    let _guard = InFlightGuard::new(&state.operations_in_flight);
    let current_version = app.package_info().version.to_string();
    let result = run_update_check(app, &state, current_version, track).await;
    // A check that finished after a channel switch belongs to the old channel.
    if result
        .track
        .eq_ignore_ascii_case(&app.state::<PrefsStore>().get().update_track)
    {
        state.record_check(&result, now_unix_ms());
    }
    result
}

fn now_unix_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Whether the background scheduler should run a check now.
pub fn auto_check_due(last_checked_at_ms: Option<i64>, now_ms: i64, busy: bool) -> bool {
    if busy {
        return false;
    }
    match last_checked_at_ms {
        Some(last) => now_ms.saturating_sub(last) >= AUTO_CHECK_INTERVAL_MS,
        None => true,
    }
}

/// Checks for desktop updates shortly after launch and then every
/// [`AUTO_CHECK_INTERVAL_MS`] for as long as the app (including its tray) runs.
pub fn spawn_background_update_checks(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(AUTO_CHECK_INITIAL_DELAY).await;
        loop {
            let due = {
                let state = app.state::<DesktopUpdaterState>();
                // Mid-flow states (checking, downloading, ready to restart) skip the check.
                !state.snapshot_in_flow()
                    && auto_check_due(
                        state.last_check().map(|(_, at)| at),
                        now_unix_ms(),
                        state.is_busy(),
                    )
            };
            if due {
                let track = app.state::<PrefsStore>().get().update_track;
                let result = check_and_record(&app, track).await;
                if let Some(msg) = result.error_message.as_deref() {
                    tracing::debug!("Background desktop update check failed: {msg}");
                }
            }
            tokio::time::sleep(AUTO_CHECK_POLL).await;
        }
    });
}

enum ResolvedSignedFeed {
    Endpoint(Url),
    UpToDate { no_release: bool },
}

/// Resolves the HTTPS `latest.json` feed URL for a signed Tauri updater build.
///
/// Honors `BOTSEAT_UPDATER_ENDPOINT` when explicitly configured; otherwise discovers the
/// `latest.json` asset on the newest matching GitHub Release for `track` (`stable` or `beta`),
/// cleanly reporting `UpToDate` when no newer release (or no GA release yet) is published.
async fn resolve_signed_updater_endpoint(
    state: &DesktopUpdaterState,
    current_version: &str,
    track: &str,
    allow_cached: bool,
) -> Result<ResolvedSignedFeed, (DesktopUpdateFailureKind, String)> {
    if let Some(explicit) = resolve_explicit_updater_endpoint(track) {
        return Ok(ResolvedSignedFeed::Endpoint(explicit));
    }
    if allow_cached && let Some(cached) = state.get_resolved_feed_url(track) {
        return Ok(ResolvedSignedFeed::Endpoint(cached));
    }

    let evaluated = check_github_releases_fallback(current_version, track).await?;
    if !evaluated.result.available {
        state.clear_resolved_feed_url();
        return Ok(ResolvedSignedFeed::UpToDate {
            no_release: evaluated.no_release,
        });
    }

    if let (Some(ver), Some(notes)) = (&evaluated.result.version, &evaluated.result.notes) {
        state.set_notes(ver.clone(), notes.clone(), evaluated.result.notes_truncated);
    }

    let manifest_url_raw = evaluated
        .download_info
        .as_ref()
        .and_then(|d| d.updater_manifest_url.as_deref())
        .ok_or_else(|| {
            let ver = evaluated.result.version.as_deref().unwrap_or("latest");
            (
                DesktopUpdateFailureKind::FeedMalformed,
                format!("Release v{ver} is missing signed updater manifest latest.json"),
            )
        })?;

    let url = Url::parse(manifest_url_raw)
        .ok()
        .filter(|u| u.scheme() == "https")
        .ok_or_else(|| {
            (
                DesktopUpdateFailureKind::FeedMalformed,
                "Release updater manifest URL must be a valid HTTPS URL".to_owned(),
            )
        })?;

    state.set_resolved_feed_url(track, url.clone());
    Ok(ResolvedSignedFeed::Endpoint(url))
}

async fn run_update_check(
    app: &AppHandle,
    state: &DesktopUpdaterState,
    current_version: String,
    track: String,
) -> DesktopUpdateCheckResult {
    emit_check_event(
        app,
        &track,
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
    if !has_configured_updater_pubkey(app) {
        return match check_github_releases_fallback(&current_version, &track).await {
            Ok(evaluated) => {
                let no_release = evaluated.no_release;
                let result = evaluated.result;
                state.set_github_release(evaluated.download_info);
                if let (Some(ver), Some(notes)) = (&result.version, &result.notes) {
                    state.set_notes(ver.clone(), notes.clone(), result.notes_truncated);
                }
                emit_check_event(
                    app,
                    &track,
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
                        error_message: (no_release && !result.available)
                            .then(|| MSG_NO_PUBLISHED_RELEASE.to_owned()),
                    },
                );
                result
            }
            Err((kind, msg)) => {
                emit_check_event(
                    app,
                    &track,
                    DesktopUpdateChangedEvent {
                        phase: "error".to_string(),
                        version: None,
                        downloaded_bytes: 0,
                        total_bytes: None,
                        failure_kind: Some(kind),
                        error_message: Some(msg.clone()),
                    },
                );
                DesktopUpdateCheckResult {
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
                }
            }
        };
    }

    let feed_url =
        match resolve_signed_updater_endpoint(state, &current_version, &track, false).await {
            Ok(ResolvedSignedFeed::Endpoint(url)) => url,
            Ok(ResolvedSignedFeed::UpToDate { no_release }) => {
                emit_check_event(
                    app,
                    &track,
                    DesktopUpdateChangedEvent {
                        phase: "up-to-date".to_string(),
                        version: None,
                        downloaded_bytes: 0,
                        total_bytes: None,
                        failure_kind: None,
                        error_message: no_release.then(|| MSG_NO_PUBLISHED_RELEASE.to_owned()),
                    },
                );
                return DesktopUpdateCheckResult {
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
                };
            }
            Err((kind, msg)) => {
                emit_check_event(
                    app,
                    &track,
                    DesktopUpdateChangedEvent {
                        phase: "error".to_string(),
                        version: None,
                        downloaded_bytes: 0,
                        total_bytes: None,
                        failure_kind: Some(kind),
                        error_message: Some(msg.clone()),
                    },
                );
                return DesktopUpdateCheckResult {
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
                };
            }
        };

    let builder_res = app.updater_builder().endpoints(vec![feed_url]);

    let updater = match builder_res.and_then(|b| b.build()) {
        Ok(u) => u,
        Err(err) => {
            let kind = classify_tauri_updater_error(&err);
            let msg = err.to_string();
            emit_check_event(
                app,
                &track,
                DesktopUpdateChangedEvent {
                    phase: "error".to_string(),
                    version: None,
                    downloaded_bytes: 0,
                    total_bytes: None,
                    failure_kind: Some(kind),
                    error_message: Some(msg.clone()),
                },
            );
            return DesktopUpdateCheckResult {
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
            };
        }
    };

    match updater.check().await {
        Ok(Some(update)) => {
            // Prefer rich GitHub release markdown notes cached during discovery when present.
            let (notes, truncated) = if let Some((_, cached_notes, cached_trunc)) =
                state.get_notes(Some(&update.version))
            {
                (Some(cached_notes), cached_trunc)
            } else {
                match update.body.as_deref() {
                    Some(raw) => {
                        let (capped, was_truncated) = cap_release_notes(raw);
                        state.set_notes(update.version.clone(), capped.clone(), was_truncated);
                        (Some(capped), was_truncated)
                    }
                    None => (None, false),
                }
            };
            emit_check_event(
                app,
                &track,
                DesktopUpdateChangedEvent {
                    phase: "available".to_string(),
                    version: Some(update.version.clone()),
                    downloaded_bytes: 0,
                    total_bytes: None,
                    failure_kind: None,
                    error_message: None,
                },
            );
            DesktopUpdateCheckResult {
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
            }
        }
        Ok(None) => {
            emit_check_event(
                app,
                &track,
                DesktopUpdateChangedEvent {
                    phase: "up-to-date".to_string(),
                    version: None,
                    downloaded_bytes: 0,
                    total_bytes: None,
                    failure_kind: None,
                    error_message: None,
                },
            );
            DesktopUpdateCheckResult {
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
            }
        }
        Err(err) => {
            let kind = classify_tauri_updater_error(&err);
            let msg = err.to_string();
            emit_check_event(
                app,
                &track,
                DesktopUpdateChangedEvent {
                    phase: "error".to_string(),
                    version: None,
                    downloaded_bytes: 0,
                    total_bytes: None,
                    failure_kind: Some(kind),
                    error_message: Some(msg.clone()),
                },
            );
            DesktopUpdateCheckResult {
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
            }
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
    let _guard = InFlightGuard::new(&state.operations_in_flight);
    emit_update_changed(&app, phase_event("downloading", None));
    let result = download_update(&app, &prefs, &state, track_override).await;
    if let Ok(None) = &result {
        // Nothing newer was published after all.
        emit_update_changed(&app, phase_event("up-to-date", None));
    }
    if let Err(err) = &result {
        // Lets every view (sidebar tag, Settings) leave the "downloading" state.
        emit_update_changed(
            &app,
            DesktopUpdateChangedEvent {
                phase: "error".to_string(),
                version: None,
                downloaded_bytes: 0,
                total_bytes: None,
                failure_kind: Some(DesktopUpdateFailureKind::DownloadFailed),
                error_message: Some(err.to_string()),
            },
        );
    }
    result
}

async fn download_update(
    app: &AppHandle,
    prefs: &PrefsStore,
    state: &DesktopUpdaterState,
    track_override: Option<String>,
) -> DesktopResult<Option<String>> {
    let current_version = app.package_info().version.to_string();
    let track = match track_override {
        Some(t) => validate_update_track(&t)?,
        None => prefs.get().update_track,
    };

    if !has_configured_updater_pubkey(app) {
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
        let _ = download_github_release_installer(app, state, &info, &current_version).await?;
        state.set_downloaded_track(&track);
        return Ok(Some(info.version));
    }

    let endpoint = match resolve_signed_updater_endpoint(state, &current_version, &track, true)
        .await
        .map_err(|(_, msg)| DesktopError::new("UPDATER_ERROR", msg))?
    {
        ResolvedSignedFeed::Endpoint(url) => url,
        ResolvedSignedFeed::UpToDate { .. } => return Ok(None),
    };
    let builder = app
        .updater_builder()
        .endpoints(vec![endpoint])
        .map_err(|e| DesktopError::internal(format!("Updater endpoint config error: {e}")))?;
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
        app,
        DesktopUpdateChangedEvent {
            phase: "ready-to-install".to_string(),
            version: Some(version.clone()),
            downloaded_bytes: 0,
            total_bytes: None,
            failure_kind: None,
            error_message: None,
        },
    );
    state.set_downloaded_track(&track);
    Ok(Some(version))
}

fn phase_event(phase: &str, version: Option<String>) -> DesktopUpdateChangedEvent {
    DesktopUpdateChangedEvent {
        phase: phase.to_owned(),
        version,
        downloaded_bytes: 0,
        total_bytes: None,
        failure_kind: None,
        error_message: None,
    }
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
    let _guard = InFlightGuard::new(&state.operations_in_flight);
    let current_version = app.package_info().version.to_string();
    let track = prefs.get().update_track;
    let before = state.snapshot(&current_version, &track);
    emit_update_changed(&app, phase_event("installing", None));
    let result = install_update(&app, &prefs, &state, track_override).await;
    // Still running: the installer was handed off (macOS/Linux) or failed. Return to the
    // state before installing so the update stays actionable.
    publish_snapshot(&app, move |_| before);
    result
}

async fn install_update(
    app: &AppHandle,
    prefs: &PrefsStore,
    state: &DesktopUpdaterState,
    track_override: Option<String>,
) -> DesktopResult<bool> {
    let current_version = app.package_info().version.to_string();
    let track = match track_override {
        Some(t) => validate_update_track(&t)?,
        // Install what was downloaded, even when it came from another channel.
        None => state
            .downloaded_track()
            .unwrap_or_else(|| prefs.get().update_track),
    };

    if !has_configured_updater_pubkey(app) {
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
            None => download_github_release_installer(app, state, &info, &current_version).await?,
        };
        launch_downloaded_installer(app, &installer_path).await?;
        return Ok(true);
    }

    let endpoint = match resolve_signed_updater_endpoint(state, &current_version, &track, true)
        .await
        .map_err(|(_, msg)| DesktopError::new("UPDATER_ERROR", msg))?
    {
        ResolvedSignedFeed::Endpoint(url) => url,
        ResolvedSignedFeed::UpToDate { .. } => return Ok(false),
    };
    let builder = app
        .updater_builder()
        .endpoints(vec![endpoint])
        .map_err(|e| DesktopError::internal(format!("Updater endpoint config error: {e}")))?;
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

    fn check_result(
        available: bool,
        failure: Option<DesktopUpdateFailureKind>,
    ) -> DesktopUpdateCheckResult {
        DesktopUpdateCheckResult {
            current_version: "0.1.0-beta.6".into(),
            track: "beta".into(),
            available,
            version: available.then(|| "0.1.0-beta.7".to_string()),
            pub_date: None,
            notes: None,
            notes_truncated: false,
            failure_kind: failure,
            error_message: failure.map(|_| "offline".to_string()),
            release_url: None,
            download_url: None,
        }
    }

    fn transition(phase: &str, version: Option<&str>) -> DesktopUpdateChangedEvent {
        DesktopUpdateChangedEvent {
            phase: phase.into(),
            version: version.map(str::to_owned),
            downloaded_bytes: 0,
            total_bytes: None,
            failure_kind: None,
            error_message: None,
        }
    }

    #[test]
    fn snapshot_follows_check_download_and_install() {
        use DesktopUpdateSnapshotStatus as S;
        let idle = DesktopUpdateSnapshot::idle("0.1.0-beta.6".into(), "beta".into());
        let checking = apply_update_event(&idle, &transition("checking", None));
        assert_eq!(checking.status, S::Checking);
        let available =
            apply_update_event(&checking, &transition("available", Some("0.1.0-beta.7")));
        assert_eq!(available.status, S::Available);
        assert_eq!(available.latest_version.as_deref(), Some("0.1.0-beta.7"));

        let mut progress = transition("downloading", Some("0.1.0-beta.7"));
        progress.downloaded_bytes = 1;
        progress.total_bytes = Some(3);
        let downloading = apply_update_event(&available, &progress);
        assert_eq!(downloading.status, S::Downloading);
        assert_eq!(downloading.progress, Some(33.0));
        assert_eq!(downloading.message.as_deref(), Some("Downloading 33%"));
        let preparing = apply_update_event(&available, &transition("downloading", None));
        assert_eq!(preparing.progress, None);
        assert_eq!(preparing.latest_version.as_deref(), Some("0.1.0-beta.7"));

        let downloaded = apply_update_event(
            &downloading,
            &transition("ready-to-install", Some("0.1.0-beta.7")),
        );
        assert_eq!(downloaded.status, S::Downloaded);
        assert_eq!(downloaded.message.as_deref(), Some(MSG_RESTART_TO_INSTALL));
        // Re-checking (checking → available) keeps the downloaded release ready to restart.
        let rechecking = apply_update_event(&downloaded, &transition("checking", None));
        assert_eq!(rechecking.status, S::Downloaded);
        let rechecked =
            apply_update_event(&rechecking, &transition("available", Some("0.1.0-beta.7")));
        assert_eq!(rechecked.status, S::Downloaded);
        let installing = apply_update_event(&downloaded, &transition("installing", None));
        assert_eq!(installing.status, S::Installing);
    }

    #[test]
    fn snapshot_reports_up_to_date_errors_and_channel_resets() {
        use DesktopUpdateSnapshotStatus as S;
        let idle = DesktopUpdateSnapshot::idle("0.1.0".into(), "stable".into());
        let current = apply_update_event(&idle, &transition("up-to-date", None));
        assert_eq!(current.status, S::UpToDate);
        assert_eq!(current.message.as_deref(), Some(MSG_UP_TO_DATE));
        let mut none_published = transition("up-to-date", None);
        none_published.error_message = Some(MSG_NO_PUBLISHED_RELEASE.into());
        assert_eq!(
            apply_update_event(&idle, &none_published)
                .message
                .as_deref(),
            Some(MSG_NO_PUBLISHED_RELEASE)
        );

        let mut failed = transition("error", None);
        failed.failure_kind = Some(DesktopUpdateFailureKind::FeedHttpStatus);
        failed.error_message =
            Some("GitHub releases API returned HTTP 503 Service Unavailable".into());
        let error = apply_update_event(&current, &failed);
        assert_eq!(error.status, S::Error);
        assert_eq!(
            error.message.as_deref(),
            Some("The update service returned HTTP 503. Try again in a few minutes.")
        );

        let available = apply_update_event(&idle, &transition("available", Some("0.2.0")));
        let cleared = apply_update_event(&available, &transition("cleared", None));
        assert_eq!(cleared.status, S::Idle);
        assert_eq!(cleared.latest_version, None);
    }

    #[test]
    fn background_check_is_due_on_first_run_and_after_interval() {
        let now = 10 * AUTO_CHECK_INTERVAL_MS;
        assert!(auto_check_due(None, now, false));
        assert!(!auto_check_due(
            Some(now - AUTO_CHECK_INTERVAL_MS + 1),
            now,
            false
        ));
        assert!(auto_check_due(
            Some(now - AUTO_CHECK_INTERVAL_MS),
            now,
            false
        ));
        // A clock that moved backwards never triggers a burst of checks.
        assert!(!auto_check_due(Some(now + 60_000), now, false));
    }

    #[test]
    fn background_check_waits_while_another_update_operation_runs() {
        let state = DesktopUpdaterState::default();
        assert!(!state.is_busy());
        {
            let _guard = InFlightGuard::new(&state.operations_in_flight);
            assert!(state.is_busy());
            assert!(!auto_check_due(None, 0, state.is_busy()));
        }
        assert!(!state.is_busy());
    }

    #[test]
    fn failed_checks_keep_the_last_known_update() {
        let state = DesktopUpdaterState::default();
        state.record_check(&check_result(true, None), 1_000);
        state.record_check(
            &check_result(false, Some(DesktopUpdateFailureKind::ServiceUnavailable)),
            2_000,
        );
        let (kept, at) = state.last_check().expect("snapshot kept");
        assert!(kept.available);
        assert_eq!(kept.version.as_deref(), Some("0.1.0-beta.7"));
        assert_eq!(at, 1_000);

        state.record_check(&check_result(false, None), 3_000);
        let (latest, at) = state.last_check().expect("snapshot replaced");
        assert!(!latest.available);
        assert_eq!(at, 3_000);

        state.clear_last_check();
        assert!(state.last_check().is_none());
    }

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

        let with_manifest = vec![serde_json::json!({
            "name": "latest.json",
            "browser_download_url": "https://github.com/jingyi0605/BotSeat/releases/download/v0.1.0-beta.10/latest.json"
        })];
        assert_eq!(
            find_updater_manifest_asset_url(&with_manifest).as_deref(),
            Some(
                "https://github.com/jingyi0605/BotSeat/releases/download/v0.1.0-beta.10/latest.json"
            )
        );
    }

    #[test]
    fn resolves_github_releases_default_endpoints_and_macos_app_bundle_eligibility() {
        if std::env::var("BOTSEAT_UPDATER_ENDPOINT").is_err() {
            let stable = resolve_track_endpoint("stable").expect("stable endpoint");
            assert!(
                stable
                    .as_str()
                    .ends_with("/releases/latest/download/latest.json"),
                "unexpected stable endpoint: {stable}"
            );
            let beta = resolve_track_endpoint("beta").expect("beta endpoint");
            assert!(
                beta.as_str().contains("/releases?per_page=10"),
                "unexpected beta endpoint: {beta}"
            );
        }

        assert_eq!(
            resolve_macos_replaceable_app_bundle(Path::new(
                "/Applications/BotSeat.app/Contents/MacOS/botseat-desktop"
            )),
            Some(PathBuf::from("/Applications/BotSeat.app"))
        );
        assert_eq!(
            resolve_macos_replaceable_app_bundle(Path::new(
                "/Users/alice/Applications/BotSeat.app/Contents/MacOS/BotSeat"
            )),
            Some(PathBuf::from("/Users/alice/Applications/BotSeat.app"))
        );
        assert_eq!(
            resolve_macos_replaceable_app_bundle(Path::new(
                "/Volumes/BotSeat/BotSeat.app/Contents/MacOS/BotSeat"
            )),
            None
        );
        assert_eq!(
            resolve_macos_replaceable_app_bundle(Path::new(
                "/private/var/folders/xx/yy/T/AppTranslocation/1234/d/BotSeat.app/Contents/MacOS/BotSeat"
            )),
            None
        );
        assert_eq!(
            resolve_macos_replaceable_app_bundle(Path::new(
                "/Users/alice/botseat-rs/apps/desktop/src-tauri/target/debug/botseat-desktop"
            )),
            None
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stages_valid_macos_dmg_bundle_and_rejects_mismatched_bundle_id() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let target_app = tmp.path().join("BotSeat.app");
        std::fs::create_dir_all(target_app.join("Contents/MacOS")).unwrap();

        let dmg_src = tmp.path().join("dmg-src");
        let src_app = dmg_src.join("BotSeat.app");
        std::fs::create_dir_all(src_app.join("Contents/MacOS")).unwrap();
        std::fs::write(
            src_app.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.botseat.desktop</string>
<key>CFBundleShortVersionString</key><string>0.1.0-beta.10</string>
</dict></plist>"#,
        )
        .unwrap();
        std::fs::write(src_app.join("Contents/MacOS/BotSeat"), "new-binary").unwrap();

        let dmg_path = tmp.path().join("BotSeat-test.dmg");
        let created = std::process::Command::new("hdiutil")
            .args(["create", "-volname", "BotSeatTest", "-srcfolder"])
            .arg(&dmg_src)
            .args(["-ov", "-format", "UDZO"])
            .arg(&dmg_path)
            .output()
            .expect("hdiutil create");
        assert!(
            created.status.success(),
            "hdiutil create failed: {}",
            String::from_utf8_lossy(&created.stderr)
        );

        let mismatch = stage_macos_dmg_app_bundle(&dmg_path, &target_app, "dev.other.app");
        assert!(mismatch.is_err(), "expected bundle id mismatch to fail");

        let (staged, backup) =
            stage_macos_dmg_app_bundle(&dmg_path, &target_app, "dev.botseat.desktop")
                .expect("expected valid dmg to stage");
        assert!(staged.is_dir());
        assert_eq!(
            std::fs::read_to_string(staged.join("Contents/MacOS/BotSeat")).unwrap(),
            "new-binary"
        );
        assert_eq!(staged.parent(), target_app.parent());
        assert_eq!(backup.parent(), target_app.parent());
    }
}
