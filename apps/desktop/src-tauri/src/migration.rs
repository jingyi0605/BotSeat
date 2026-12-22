use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tracing::{info, warn};

use crate::error::{DesktopError, DesktopResult};
use crate::window::ensure_main_window;

pub const MIGRATION_MARKER_FILE: &str = "migration-electron-v1.json";
const MAX_JOURNAL_BYTES: u64 = 4 * 1024 * 1024;
const MAX_STAGING_FILE_BYTES: u64 = 200 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MigrationStatus {
    NotNeeded,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Completed,
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StepCheckpoint {
    pub status: StepStatus,
    pub migrated_count: usize,
    pub skipped_existing_count: usize,
    #[serde(default)]
    pub source_hashes: BTreeMap<String, String>,
    #[serde(default)]
    pub quarantined_files: Vec<String>,
}

impl Default for StepCheckpoint {
    fn default() -> Self {
        Self {
            status: StepStatus::Pending,
            migrated_count: 0,
            skipped_existing_count: 0,
            source_hashes: BTreeMap::new(),
            quarantined_files: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigrationMarker {
    pub schema_version: u32,
    pub status: MigrationStatus,
    pub legacy_dir: Option<String>,
    pub updated_at_ms: u64,
    pub durable_send_files: StepCheckpoint,
    pub durable_send_journal: StepCheckpoint,
    pub bot_dock_settings: StepCheckpoint,
    pub legacy_server_profiles: StepCheckpoint,
}

impl MigrationMarker {
    fn new(legacy_dir: Option<&Path>, status: MigrationStatus) -> Self {
        Self {
            schema_version: 1,
            status,
            legacy_dir: legacy_dir.map(|p| p.display().to_string()),
            updated_at_ms: now_ms(),
            durable_send_files: StepCheckpoint::default(),
            durable_send_journal: StepCheckpoint::default(),
            bot_dock_settings: StepCheckpoint::default(),
            legacy_server_profiles: StepCheckpoint::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratedServerProfile {
    pub server_url: String,
    pub space_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enterprise_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enterprise_name: Option<String>,
    pub requires_reauth: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratedServerProfilesFile {
    pub schema_version: u32,
    pub last_server_url: Option<String>,
    pub profiles: Vec<MigratedServerProfile>,
}

/// Runtime state holding the latest migration marker for read-only IPC queries.
pub struct MigrationState {
    marker: Mutex<MigrationMarker>,
}

impl MigrationState {
    pub fn new(marker: MigrationMarker) -> Self {
        Self {
            marker: Mutex::new(marker),
        }
    }

    pub fn snapshot(&self) -> MigrationMarker {
        self.marker
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| MigrationMarker::new(None, MigrationStatus::NotNeeded))
    }
}

/// Runs the one-shot, idempotent, re-entrant Electron -> Tauri local data migration on startup.
pub fn run_startup_migration(app: &AppHandle) -> MigrationMarker {
    let app_data_dir = match app.path().app_data_dir() {
        Ok(dir) => dir,
        Err(err) => {
            warn!("Unable to resolve app_data_dir for Electron migration: {err}");
            return MigrationMarker::new(None, MigrationStatus::NotNeeded);
        }
    };

    let candidates = default_legacy_electron_dirs(&app_data_dir);
    let legacy_dir = candidates.into_iter().find(|dir| has_legacy_artifacts(dir));

    match migrate_electron_data(&app_data_dir, legacy_dir.as_deref()) {
        Ok(marker) => {
            if marker.status == MigrationStatus::Completed && marker.legacy_dir.is_some() {
                info!(
                    legacy_dir = ?marker.legacy_dir,
                    files = marker.durable_send_files.migrated_count,
                    journals = marker.durable_send_journal.migrated_count,
                    dock = marker.bot_dock_settings.migrated_count,
                    profiles = marker.legacy_server_profiles.migrated_count,
                    "Electron local data migration completed"
                );
            }
            marker
        }
        Err(err) => {
            warn!(
                "Electron local data migration failed cleanly without touching legacy source: {err}"
            );
            MigrationMarker::new(legacy_dir.as_deref(), MigrationStatus::InProgress)
        }
    }
}

/// Core testable migration entry point.
///
/// Order (Spec 012 §2.3.1a):
/// 1. `durable-send-files` -> `<appData>/durable-staging/` (verified by byte size & SHA-256)
/// 2. `durable-send-journal` -> `<appData>/durable-send/<scopeHash>.a.json` (dual-slot envelope)
/// 3. `bot-dock-settings.json` -> `<appData>/botdock-settings.json`
/// 4. legacy login / server profiles -> `<appData>/migrated-server-profiles.json` (tokens stripped)
///
/// Guarantees:
/// - Millisecond fast-path skip once `migration-electron-v1.json` has `status = "completed"`.
/// - Checkpoints persisted after each step so interrupted runs resume cleanly.
/// - Never overwrites existing files already created in `<appData>`.
/// - Never deletes or mutates the legacy source directory (kept as read-only backup).
/// - Corrupt legacy files are quarantined into marker telemetry rather than aborting migration.
pub fn migrate_electron_data(
    app_data_dir: &Path,
    legacy_dir: Option<&Path>,
) -> DesktopResult<MigrationMarker> {
    let marker_path = app_data_dir.join(MIGRATION_MARKER_FILE);

    if let Some(existing) = read_marker(&marker_path)
        && existing.status == MigrationStatus::Completed
    {
        return Ok(existing);
    }

    let Some(legacy_root) = legacy_dir.filter(|d| d.is_dir() && *d != app_data_dir) else {
        let marker = MigrationMarker::new(None, MigrationStatus::NotNeeded);
        return Ok(marker);
    };

    fs::create_dir_all(app_data_dir)
        .map_err(|e| DesktopError::storage(format!("Failed to create app data dir: {e}")))?;

    let mut marker = read_marker(&marker_path)
        .unwrap_or_else(|| MigrationMarker::new(Some(legacy_root), MigrationStatus::InProgress));
    marker.status = MigrationStatus::InProgress;
    marker.legacy_dir = Some(legacy_root.display().to_string());

    if marker.durable_send_files.status == StepStatus::Pending {
        marker.durable_send_files = migrate_durable_send_files(legacy_root, app_data_dir)?;
        marker.updated_at_ms = now_ms();
        write_json_atomic(&marker_path, &marker)?;
    }

    if marker.durable_send_journal.status == StepStatus::Pending {
        marker.durable_send_journal = migrate_durable_send_journals(legacy_root, app_data_dir)?;
        marker.updated_at_ms = now_ms();
        write_json_atomic(&marker_path, &marker)?;
    }

    if marker.bot_dock_settings.status == StepStatus::Pending {
        marker.bot_dock_settings = migrate_bot_dock_settings(legacy_root, app_data_dir)?;
        marker.updated_at_ms = now_ms();
        write_json_atomic(&marker_path, &marker)?;
    }

    if marker.legacy_server_profiles.status == StepStatus::Pending {
        marker.legacy_server_profiles = migrate_legacy_server_profiles(legacy_root, app_data_dir)?;
        marker.updated_at_ms = now_ms();
        write_json_atomic(&marker_path, &marker)?;
    }

    marker.status = MigrationStatus::Completed;
    marker.updated_at_ms = now_ms();
    write_json_atomic(&marker_path, &marker)?;
    Ok(marker)
}

fn migrate_durable_send_files(
    legacy_root: &Path,
    app_data_dir: &Path,
) -> DesktopResult<StepCheckpoint> {
    let src_dir = legacy_root.join("durable-send-files");
    if !src_dir.is_dir() {
        return Ok(StepCheckpoint {
            status: StepStatus::Skipped,
            ..Default::default()
        });
    }

    let dst_dir = app_data_dir.join("durable-staging");
    fs::create_dir_all(&dst_dir)
        .map_err(|e| DesktopError::storage(format!("Failed to create durable-staging dir: {e}")))?;

    let mut cp = StepCheckpoint::default();
    let entries = fs::read_dir(&src_dir)
        .map_err(|e| DesktopError::storage(format!("Failed to read durable-send-files: {e}")))?;

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_safe_flat_filename(name) {
            cp.quarantined_files.push(name.to_string());
            continue;
        }
        if meta.len() > MAX_STAGING_FILE_BYTES {
            cp.quarantined_files.push(name.to_string());
            continue;
        }

        let dst_path = dst_dir.join(name);
        if dst_path.exists() {
            cp.skipped_existing_count += 1;
            continue;
        }

        let src_hash = match hash_file_sha256(&path) {
            Ok(h) => h,
            Err(_) => {
                cp.quarantined_files.push(name.to_string());
                continue;
            }
        };
        cp.source_hashes.insert(name.to_string(), src_hash.clone());

        let tmp_dst = dst_dir.join(format!("{name}.migrating"));
        if fs::copy(&path, &tmp_dst).is_err() {
            let _ = fs::remove_file(&tmp_dst);
            cp.quarantined_files.push(name.to_string());
            continue;
        }

        let copied_ok = fs::metadata(&tmp_dst)
            .map(|m| m.len() == meta.len())
            .unwrap_or(false)
            && hash_file_sha256(&tmp_dst)
                .map(|h| h == src_hash)
                .unwrap_or(false);

        if !copied_ok {
            let _ = fs::remove_file(&tmp_dst);
            cp.quarantined_files.push(name.to_string());
            continue;
        }

        set_file_mode_0600(&tmp_dst);
        fs::rename(&tmp_dst, &dst_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_dst);
            DesktopError::storage(format!(
                "Failed to commit migrated staging file '{name}': {e}"
            ))
        })?;
        cp.migrated_count += 1;
    }

    cp.status = StepStatus::Completed;
    Ok(cp)
}

fn migrate_durable_send_journals(
    legacy_root: &Path,
    app_data_dir: &Path,
) -> DesktopResult<StepCheckpoint> {
    let mut candidate_files: Vec<PathBuf> = Vec::new();

    let single_file = legacy_root.join("durable-send-journal.json");
    if single_file.is_file() {
        candidate_files.push(single_file);
    }
    let dir_path = legacy_root.join("durable-send-journal");
    if dir_path.is_dir()
        && let Ok(entries) = fs::read_dir(&dir_path)
    {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("json") {
                candidate_files.push(p);
            }
        }
    }

    if candidate_files.is_empty() {
        return Ok(StepCheckpoint {
            status: StepStatus::Skipped,
            ..Default::default()
        });
    }

    let dst_dir = app_data_dir.join("durable-send");
    fs::create_dir_all(&dst_dir)
        .map_err(|e| DesktopError::storage(format!("Failed to create durable-send dir: {e}")))?;

    let mut cp = StepCheckpoint::default();

    for src in candidate_files {
        let label = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("journal.json")
            .to_string();

        let Ok(meta) = fs::symlink_metadata(&src) else {
            continue;
        };
        if meta.file_type().is_symlink() || meta.len() > MAX_JOURNAL_BYTES {
            cp.quarantined_files.push(label);
            continue;
        }

        let Ok(raw_bytes) = fs::read(&src) else {
            cp.quarantined_files.push(label);
            continue;
        };
        cp.source_hashes
            .insert(label.clone(), sha256_hex(&raw_bytes));

        let Ok(parsed) = serde_json::from_slice::<Value>(&raw_bytes) else {
            cp.quarantined_files.push(label);
            continue;
        };

        let scoped_journals = extract_scoped_journals(&label, parsed);
        if scoped_journals.is_empty() {
            cp.quarantined_files.push(label);
            continue;
        }

        for (scope, journal_val) in scoped_journals {
            let scope_hash = sha256_hex(scope.as_bytes());
            let slot_a = dst_dir.join(format!("{scope_hash}.a.json"));
            let slot_b = dst_dir.join(format!("{scope_hash}.b.json"));
            if slot_a.exists() || slot_b.exists() {
                cp.skipped_existing_count += 1;
                continue;
            }

            let envelope = json!({
                "generation": 1u64,
                "scope": scope,
                "journal": journal_val,
            });
            write_json_atomic(&slot_a, &envelope)?;
            cp.migrated_count += 1;
        }
    }

    cp.status = StepStatus::Completed;
    Ok(cp)
}

fn extract_scoped_journals(file_label: &str, value: Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(mut map) => {
            if let Some(scope) = map
                .get("scope")
                .and_then(|v| v.as_str())
                .map(str::to_string)
            {
                let journal = map.remove("journal").unwrap_or(Value::Object(map));
                return vec![(scope, journal)];
            }
            if let Some(scopes) = map.remove("scopes").and_then(|v| v.as_object().cloned()) {
                return scopes.into_iter().collect();
            }
            if map.contains_key("entries")
                || map.contains_key("items")
                || map.contains_key("pending")
            {
                let scope = file_label
                    .strip_suffix(".json")
                    .unwrap_or("legacy-default")
                    .to_string();
                return vec![(scope, Value::Object(map))];
            }
            Vec::new()
        }
        Value::Array(items) => {
            let scope = file_label
                .strip_suffix(".json")
                .unwrap_or("legacy-default")
                .to_string();
            vec![(scope, json!({ "entries": items }))]
        }
        _ => Vec::new(),
    }
}

fn migrate_bot_dock_settings(
    legacy_root: &Path,
    app_data_dir: &Path,
) -> DesktopResult<StepCheckpoint> {
    let src = legacy_root.join("bot-dock-settings.json");
    if !src.is_file() {
        return Ok(StepCheckpoint {
            status: StepStatus::Skipped,
            ..Default::default()
        });
    }

    let mut cp = StepCheckpoint::default();
    let dst = app_data_dir.join("botdock-settings.json");
    if dst.exists() {
        cp.skipped_existing_count = 1;
        cp.status = StepStatus::Completed;
        return Ok(cp);
    }

    let Ok(raw) = fs::read(&src) else {
        cp.quarantined_files.push("bot-dock-settings.json".into());
        cp.status = StepStatus::Completed;
        return Ok(cp);
    };
    cp.source_hashes
        .insert("bot-dock-settings.json".into(), sha256_hex(&raw));

    let Ok(parsed) = serde_json::from_slice::<Value>(&raw) else {
        cp.quarantined_files.push("bot-dock-settings.json".into());
        cp.status = StepStatus::Completed;
        return Ok(cp);
    };

    let Some(obj) = parsed.as_object() else {
        cp.quarantined_files.push("bot-dock-settings.json".into());
        cp.status = StepStatus::Completed;
        return Ok(cp);
    };

    let normalized = json!({
        "enabled": obj.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        "position": obj.get("position").cloned().unwrap_or(Value::Null),
        "hiddenUntil": obj.get("hiddenUntil").or_else(|| obj.get("hidden_until")).cloned().unwrap_or(Value::Null),
    });

    write_json_atomic(&dst, &normalized)?;
    cp.migrated_count = 1;
    cp.status = StepStatus::Completed;
    Ok(cp)
}

fn migrate_legacy_server_profiles(
    legacy_root: &Path,
    app_data_dir: &Path,
) -> DesktopResult<StepCheckpoint> {
    const CANDIDATE_NAMES: &[&str] = &[
        "server-profiles.json",
        "auth-state.json",
        "session.json",
        "config.json",
    ];

    let existing_sources: Vec<PathBuf> = CANDIDATE_NAMES
        .iter()
        .map(|name| legacy_root.join(name))
        .filter(|p| p.is_file())
        .collect();

    if existing_sources.is_empty() {
        return Ok(StepCheckpoint {
            status: StepStatus::Skipped,
            ..Default::default()
        });
    }

    let mut cp = StepCheckpoint::default();
    let dst = app_data_dir.join("migrated-server-profiles.json");
    if dst.exists() {
        cp.skipped_existing_count = 1;
        cp.status = StepStatus::Completed;
        return Ok(cp);
    }

    let mut profiles: Vec<MigratedServerProfile> = Vec::new();
    let mut last_server_url: Option<String> = None;

    for src in existing_sources {
        let name = src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("legacy-auth.json")
            .to_string();
        let Ok(raw) = fs::read(&src) else {
            cp.quarantined_files.push(name);
            continue;
        };
        cp.source_hashes.insert(name.clone(), sha256_hex(&raw));

        let Ok(parsed) = serde_json::from_slice::<Value>(&raw) else {
            cp.quarantined_files.push(name);
            continue;
        };

        collect_sanitized_profiles(&parsed, &mut profiles, &mut last_server_url);
    }

    // Deduplicate by (server_url, space_kind)
    let mut deduped: Vec<MigratedServerProfile> = Vec::new();
    for p in profiles {
        if !deduped.iter().any(|existing| {
            existing.server_url == p.server_url && existing.space_kind == p.space_kind
        }) {
            deduped.push(p);
        }
    }

    if deduped.is_empty() {
        cp.status = StepStatus::Completed;
        return Ok(cp);
    }

    if last_server_url.is_none() {
        last_server_url = deduped.first().map(|p| p.server_url.clone());
    }

    let payload = MigratedServerProfilesFile {
        schema_version: 1,
        last_server_url,
        profiles: deduped,
    };
    write_json_atomic(&dst, &payload)?;
    cp.migrated_count = payload.profiles.len();
    cp.status = StepStatus::Completed;
    Ok(cp)
}

/// Extracts ONLY safe server URL and space metadata, intentionally discarding
/// legacy session tokens, cookies, and passwords per Spec 002 / Spec 012 security rules.
fn collect_sanitized_profiles(
    value: &Value,
    out: &mut Vec<MigratedServerProfile>,
    last_url: &mut Option<String>,
) {
    let Some(obj) = value.as_object() else {
        return;
    };

    if let Some(url) = obj
        .get("lastServerUrl")
        .or_else(|| obj.get("selectedServerUrl"))
        .or_else(|| obj.get("serverUrl"))
        .or_else(|| obj.get("server_url"))
        .and_then(Value::as_str)
        .and_then(normalize_http_url)
    {
        if last_url.is_none() {
            *last_url = Some(url.clone());
        }
        let space_kind = extract_space_kind(obj);
        out.push(MigratedServerProfile {
            server_url: url,
            space_kind,
            enterprise_id: obj
                .get("enterpriseId")
                .or_else(|| obj.get("enterprise_id"))
                .and_then(Value::as_str)
                .map(str::to_string),
            enterprise_name: obj
                .get("enterpriseName")
                .or_else(|| obj.get("enterprise_name"))
                .and_then(Value::as_str)
                .map(str::to_string),
            requires_reauth: true,
        });
    }

    for list_key in ["profiles", "servers", "spaces"] {
        if let Some(arr) = obj.get(list_key).and_then(Value::as_array) {
            for item in arr {
                collect_sanitized_profiles(item, out, last_url);
            }
        }
    }
}

fn extract_space_kind(obj: &serde_json::Map<String, Value>) -> String {
    let raw = obj
        .get("spaceKind")
        .or_else(|| obj.get("space_kind"))
        .or_else(|| obj.get("spaceType"))
        .and_then(Value::as_str)
        .unwrap_or("personal");
    if raw.eq_ignore_ascii_case("enterprise")
        || obj
            .get("connectToEnterprise")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        "enterprise".to_string()
    } else {
        "personal".to_string()
    }
}

fn normalize_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if (trimmed.starts_with("http://") || trimmed.starts_with("https://")) && trimmed.len() <= 512 {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn default_legacy_electron_dirs(current_app_data: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(parent) = current_app_data.parent() {
        for legacy_name in ["BotSeat", "botseat", "OutcomeGo", "outcomego"] {
            let candidate = parent.join(legacy_name);
            if candidate != current_app_data {
                dirs.push(candidate);
            }
        }
    }
    dirs
}

fn has_legacy_artifacts(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    [
        "durable-send-files",
        "durable-send-journal",
        "durable-send-journal.json",
        "bot-dock-settings.json",
        "server-profiles.json",
        "auth-state.json",
        "session.json",
    ]
    .iter()
    .any(|name| dir.join(name).exists())
}

fn is_safe_flat_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 180
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.bytes().any(|b| b == 0 || b.is_ascii_control())
}

fn hash_file_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

fn read_marker(path: &Path) -> Option<MigrationMarker> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> DesktopResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| DesktopError::storage(format!("Failed to create parent dir: {e}")))?;
    }
    let tmp = path.with_extension("json.next");
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| DesktopError::storage(format!("Failed to serialize JSON: {e}")))?;
    fs::write(&tmp, bytes)
        .map_err(|e| DesktopError::storage(format!("Failed to write temp file: {e}")))?;
    set_file_mode_0600(&tmp);
    fs::rename(&tmp, path)
        .map_err(|e| DesktopError::storage(format!("Failed to commit atomic file: {e}")))?;
    Ok(())
}

fn set_file_mode_0600(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[tauri::command]
pub fn migration_get_status(
    window: WebviewWindow,
    state: State<'_, MigrationState>,
) -> DesktopResult<MigrationMarker> {
    ensure_main_window(&window, "migration_get_status")?;
    Ok(state.snapshot())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn seed_legacy_electron_dir(root: &Path) {
        let files_dir = root.join("durable-send-files");
        fs::create_dir_all(&files_dir).unwrap();
        fs::write(files_dir.join("att-001.bin"), b"binary-attachment-payload").unwrap();

        let journal_dir = root.join("durable-send-journal");
        fs::create_dir_all(&journal_dir).unwrap();
        fs::write(
            journal_dir.join("personal.json"),
            serde_json::to_vec_pretty(&json!({
                "scope": "personal|http://127.0.0.1:8787|user-1",
                "journal": {
                    "entries": [
                        {
                            "nonce": "nonce-1234",
                            "channelId": "chan-1",
                            "content": "Unsent draft before upgrade",
                            "stagedAttachments": ["att-001.bin"]
                        }
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        fs::write(
            root.join("bot-dock-settings.json"),
            serde_json::to_vec_pretty(&json!({
                "enabled": true,
                "position": { "x": 1240, "y": 780, "width": 168 },
                "hiddenUntil": 1900000000000i64
            }))
            .unwrap(),
        )
        .unwrap();

        fs::write(
            root.join("auth-state.json"),
            serde_json::to_vec_pretty(&json!({
                "serverUrl": "https://hub.xinghe.example/",
                "spaceKind": "enterprise",
                "enterpriseId": "ent-01",
                "enterpriseName": "星河科技",
                "sessionToken": "SUPER_SECRET_LEGACY_TOKEN",
                "cookie": "sid=should-never-be-migrated"
            }))
            .unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn performs_full_idempotent_first_time_migration_and_strips_tokens() {
        let tmp = tempdir().unwrap();
        let legacy = tmp.path().join("legacy-electron");
        let app_data = tmp.path().join("tauri-app-data");
        seed_legacy_electron_dir(&legacy);

        let report = migrate_electron_data(&app_data, Some(&legacy)).unwrap();
        assert_eq!(report.status, MigrationStatus::Completed);
        assert_eq!(report.durable_send_files.migrated_count, 1);
        assert_eq!(report.durable_send_journal.migrated_count, 1);
        assert_eq!(report.bot_dock_settings.migrated_count, 1);
        assert_eq!(report.legacy_server_profiles.migrated_count, 1);

        // Verify staged binary file integrity
        assert_eq!(
            fs::read(app_data.join("durable-staging/att-001.bin")).unwrap(),
            b"binary-attachment-payload"
        );

        // Verify dual-slot journal envelope preserves nonce and attachment ref
        let scope_hash = sha256_hex(b"personal|http://127.0.0.1:8787|user-1");
        let journal_raw =
            fs::read_to_string(app_data.join(format!("durable-send/{scope_hash}.a.json"))).unwrap();
        let journal: Value = serde_json::from_str(&journal_raw).unwrap();
        assert_eq!(journal["generation"], 1);
        assert_eq!(journal["journal"]["entries"][0]["nonce"], "nonce-1234");

        // Verify BotDock settings migrated
        let dock_raw = fs::read_to_string(app_data.join("botdock-settings.json")).unwrap();
        let dock: Value = serde_json::from_str(&dock_raw).unwrap();
        assert_eq!(dock["enabled"], true);
        assert_eq!(dock["position"]["x"], 1240);

        // Verify legacy session tokens are strictly stripped from migrated server profiles
        let profiles_raw =
            fs::read_to_string(app_data.join("migrated-server-profiles.json")).unwrap();
        assert!(!profiles_raw.contains("SUPER_SECRET_LEGACY_TOKEN"));
        assert!(!profiles_raw.contains("should-never-be-migrated"));
        let profiles: MigratedServerProfilesFile = serde_json::from_str(&profiles_raw).unwrap();
        assert_eq!(
            profiles.last_server_url.as_deref(),
            Some("https://hub.xinghe.example")
        );
        assert_eq!(profiles.profiles[0].space_kind, "enterprise");
        assert!(profiles.profiles[0].requires_reauth);

        // Legacy source remains untouched as read-only backup
        assert!(legacy.join("durable-send-files/att-001.bin").is_file());
        assert!(legacy.join("bot-dock-settings.json").is_file());

        // Second run skips immediately without altering anything
        let second = migrate_electron_data(&app_data, Some(&legacy)).unwrap();
        assert_eq!(second, report);
    }

    #[test]
    fn resumes_from_partial_checkpoint_after_interruption_without_overwriting_new_data() {
        let tmp = tempdir().unwrap();
        let legacy = tmp.path().join("legacy-electron");
        let app_data = tmp.path().join("tauri-app-data");
        seed_legacy_electron_dir(&legacy);
        fs::create_dir_all(&app_data).unwrap();

        // Simulate a previous run that crashed after step 1, and user already created new BotDock settings
        let mut partial = MigrationMarker::new(Some(&legacy), MigrationStatus::InProgress);
        partial.durable_send_files.status = StepStatus::Completed;
        partial.durable_send_files.migrated_count = 1;
        write_json_atomic(&app_data.join(MIGRATION_MARKER_FILE), &partial).unwrap();

        fs::write(
            app_data.join("botdock-settings.json"),
            r#"{"enabled":false,"position":{"x":99,"y":99,"width":100},"hiddenUntil":null}"#,
        )
        .unwrap();

        let resumed = migrate_electron_data(&app_data, Some(&legacy)).unwrap();
        assert_eq!(resumed.status, MigrationStatus::Completed);
        // Step 1 stayed completed from checkpoint
        assert_eq!(resumed.durable_send_files.migrated_count, 1);
        // Step 2 & 4 migrated on resume
        assert_eq!(resumed.durable_send_journal.migrated_count, 1);
        assert_eq!(resumed.legacy_server_profiles.migrated_count, 1);
        // Step 3 preserved newer Tauri BotDock settings
        assert_eq!(resumed.bot_dock_settings.migrated_count, 0);
        assert_eq!(resumed.bot_dock_settings.skipped_existing_count, 1);
        let dock: Value = serde_json::from_str(
            &fs::read_to_string(app_data.join("botdock-settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(dock["enabled"], false);
        assert_eq!(dock["position"]["x"], 99);
    }

    #[test]
    fn quarantines_corrupt_legacy_files_without_blocking_valid_items() {
        let tmp = tempdir().unwrap();
        let legacy = tmp.path().join("legacy-electron");
        let app_data = tmp.path().join("tauri-app-data");
        seed_legacy_electron_dir(&legacy);

        // Inject corrupt JSON files alongside valid ones
        fs::write(
            legacy.join("durable-send-journal/corrupt.json"),
            b"{not-valid-json",
        )
        .unwrap();
        fs::write(legacy.join("bot-dock-settings.json"), b"<<<broken>>>").unwrap();

        let report = migrate_electron_data(&app_data, Some(&legacy)).unwrap();
        assert_eq!(report.status, MigrationStatus::Completed);
        assert_eq!(report.durable_send_journal.migrated_count, 1);
        assert!(
            report
                .durable_send_journal
                .quarantined_files
                .contains(&"corrupt.json".to_string())
        );
        assert!(
            report
                .bot_dock_settings
                .quarantined_files
                .contains(&"bot-dock-settings.json".to_string())
        );
        assert_eq!(report.legacy_server_profiles.migrated_count, 1);
    }
}
