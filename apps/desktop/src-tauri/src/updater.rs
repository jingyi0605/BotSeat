use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_updater::UpdaterExt;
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

    fn downloaded_version(&self) -> Option<String> {
        self.downloaded_bytes
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|(v, _)| v.clone()))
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

/// Evaluate a GitHub Releases API JSON payload (`/releases/latest` or `/releases?per_page=10`)
/// against `current_version` and `track` (`stable` or `beta`), matching `OutcomeGo` REQ-05.
/// Prefers `desktop-v*` releases when present and falls back to unified `v*` releases.
pub fn evaluate_github_releases_payload(
    payload: &serde_json::Value,
    current_version: &str,
    track: &str,
) -> DesktopUpdateCheckResult {
    let allow_prerelease = track.eq_ignore_ascii_case("beta");
    let current_parsed = parse_semver_lenient(current_version);
    let mut best_desktop: Option<(semver::Version, String, Option<String>, Option<String>)> = None;
    let mut best_any: Option<(semver::Version, String, Option<String>, Option<String>)> = None;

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
        let make_entry = || {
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
            (parsed.clone(), ver_str, pub_date, body)
        };
        if is_desktop_tag {
            if best_desktop.as_ref().is_none_or(|(b, _, _, _)| parsed > *b) {
                best_desktop = Some(make_entry());
            }
        } else if best_any.as_ref().is_none_or(|(b, _, _, _)| parsed > *b) {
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

    if let Some((best_ver, best_str, pub_date, body)) = best {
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
            return DesktopUpdateCheckResult {
                current_version: current_version.to_owned(),
                track: track.to_owned(),
                available: true,
                version: Some(best_str),
                pub_date,
                notes,
                notes_truncated,
                failure_kind: None,
                error_message: None,
            };
        }
    }

    DesktopUpdateCheckResult {
        current_version: current_version.to_owned(),
        track: track.to_owned(),
        available: false,
        version: None,
        pub_date: None,
        notes: None,
        notes_truncated: false,
        failure_kind: None,
        error_message: None,
    }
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
) -> Result<DesktopUpdateCheckResult, (DesktopUpdateFailureKind, String)> {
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

    Ok(evaluate_github_releases_payload(
        &payload,
        current_version,
        track,
    ))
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
    let configured = has_configured_updater_pubkey(&app) && endpoint.is_some();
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

    // Non-feed / unsigned builds (empty updater pubkey) check GitHub Releases directly
    // honoring `stable` (/releases/latest) vs `beta` (/releases?per_page=10), matching OutcomeGo REQ-05.
    if !has_configured_updater_pubkey(&app) {
        return match check_github_releases_fallback(&current_version, &track).await {
            Ok(result) => {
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
    if !has_configured_updater_pubkey(&app) {
        return Err(DesktopError::new(
            "UPDATER_UNCONFIGURED",
            "In-app signed updates are not configured in this build. Download the release directly from GitHub Releases.",
        ));
    }
    let track = match track_override {
        Some(t) => validate_update_track(&t)?,
        None => prefs.get().update_track,
    };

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
    if !has_configured_updater_pubkey(&app) {
        return Err(DesktopError::new(
            "UPDATER_UNCONFIGURED",
            "In-app signed updates are not configured in this build. Download the release directly from GitHub Releases.",
        ));
    }
    let track = match track_override {
        Some(t) => validate_update_track(&t)?,
        None => prefs.get().update_track,
    };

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
}
