//! Desktop local storage summary and safe cleanup commands (`Spec 022`).
//!
//! Measures and cleans desktop client caches/logs as well as local managed-stack
//! auxiliary directories (`logs`, `backups`, `runtime`, `engine`) while skipping symlinks
//! and never double-counting `<install_dir>/data` (already reported by server API).

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::error::{DesktopError, DesktopResult};
use crate::local_deploy::LocalDeployManager;
use crate::window::MAIN_WINDOW_LABEL;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LocalDirMetric {
    pub bytes: u64,
    pub file_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopStorageSummaryView {
    pub attachment_preview_cache: LocalDirMetric,
    pub favicon_cache: LocalDirMetric,
    pub other_client_cache: LocalDirMetric,
    pub draft_and_staging: LocalDirMetric,
    pub client_logs: LocalDirMetric,
    pub local_installed: bool,
    pub local_install_dir: Option<String>,
    pub local_service_logs: LocalDirMetric,
    pub local_backups: LocalDirMetric,
    pub local_runtime: LocalDirMetric,
    pub local_engine: LocalDirMetric,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopStorageCleanupRequest {
    /// One of `"attachment_cache"`, `"logs"`, `"client_cache"`.
    pub scope: String,
    /// Optional retention window in days for log cleanup (`None` or `0` = clear all).
    pub retain_days: Option<u32>,
    /// Whether the currently connected server is the local managed stack.
    /// When false (remote server or Enterprise Hub), local stack logs under `<install_dir>` are untouched.
    #[serde(default)]
    pub include_local_stack: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopStorageCleanupReport {
    pub ok: bool,
    pub scope: String,
    pub deleted_files: u64,
    pub truncated_files: u64,
    pub freed_bytes: u64,
}

struct StorageRoots {
    app_cache_dir: PathBuf,
    app_data_dir: PathBuf,
    app_log_dir: Option<PathBuf>,
    local_install_dir: Option<PathBuf>,
    local_installed: bool,
}

fn ensure_main_window(window: &WebviewWindow, command: &str) -> DesktopResult<()> {
    if window.label() != MAIN_WINDOW_LABEL {
        return Err(DesktopError::forbidden_window(window.label(), command));
    }
    Ok(())
}

fn resolve_roots(app: &AppHandle, include_local_stack: bool) -> StorageRoots {
    let app_cache_dir = app
        .path()
        .app_cache_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("botseat-cache"));
    let app_data_dir = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| std::env::temp_dir().join("botseat-desktop"));
    let app_log_dir = app.path().app_log_dir().ok();

    let (local_install_dir, local_installed) = if include_local_stack {
        if let Some(mgr) = app.try_state::<LocalDeployManager>() {
            let meta = mgr.load_meta();
            let dir = mgr.resolved_install_dir();
            let exists = dir.is_dir();
            (exists.then_some(dir), meta.installed)
        } else {
            (None, false)
        }
    } else {
        (None, false)
    };

    StorageRoots {
        app_cache_dir,
        app_data_dir,
        app_log_dir,
        local_install_dir,
        local_installed,
    }
}

#[tauri::command]
pub async fn desktop_storage_summary(
    app: AppHandle,
    window: WebviewWindow,
    include_local_stack: Option<bool>,
) -> DesktopResult<DesktopStorageSummaryView> {
    ensure_main_window(&window, "desktop_storage_summary")?;
    let roots = resolve_roots(&app, include_local_stack.unwrap_or(false));
    tauri::async_runtime::spawn_blocking(move || compute_summary(&roots))
        .await
        .map_err(|e| DesktopError::internal(format!("Storage summary task failed: {e}")))
}

#[tauri::command]
pub async fn desktop_storage_cleanup(
    app: AppHandle,
    window: WebviewWindow,
    request: DesktopStorageCleanupRequest,
) -> DesktopResult<DesktopStorageCleanupReport> {
    ensure_main_window(&window, "desktop_storage_cleanup")?;
    let scope = request.scope.trim().to_ascii_lowercase();
    if !matches!(scope.as_str(), "attachment_cache" | "logs" | "client_cache") {
        return Err(DesktopError::invalid_input(
            "scope must be 'attachment_cache', 'logs', or 'client_cache'",
        ));
    }
    let roots = resolve_roots(&app, request.include_local_stack);
    let retain_days = request.retain_days.filter(|&d| d > 0);
    tauri::async_runtime::spawn_blocking(move || execute_cleanup(&roots, &scope, retain_days))
        .await
        .map_err(|e| DesktopError::internal(format!("Storage cleanup task failed: {e}")))?
}

fn compute_summary(roots: &StorageRoots) -> DesktopStorageSummaryView {
    let open_asset_dir = roots.app_cache_dir.join("open-asset");
    let favicons_dir = roots.app_cache_dir.join("link-favicons");

    let attachment_preview_cache = measure_dir(&open_asset_dir, &[]);
    let favicon_cache = measure_dir(&favicons_dir, &[]);
    let other_client_cache = measure_dir(&roots.app_cache_dir, &[open_asset_dir, favicons_dir]);

    let draft_att = measure_dir(&roots.app_data_dir.join("chat-draft-attachments"), &[]);
    let durable_staging = measure_dir(&roots.app_data_dir.join("durable-staging"), &[]);
    let draft_and_staging = LocalDirMetric {
        bytes: draft_att.bytes.saturating_add(durable_staging.bytes),
        file_count: draft_att
            .file_count
            .saturating_add(durable_staging.file_count),
    };

    let client_logs = roots
        .app_log_dir
        .as_deref()
        .map(|p| measure_dir(p, &[]))
        .unwrap_or_default();

    let (local_service_logs, local_backups, local_runtime, local_engine, local_install_dir) =
        if let Some(install_dir) = roots.local_install_dir.as_deref() {
            let mut logs = measure_dir(&install_dir.join("logs"), &[]);
            for extra in ["update.log", "update-events.jsonl"] {
                let m = measure_single_file(&install_dir.join(extra));
                logs.bytes = logs.bytes.saturating_add(m.bytes);
                logs.file_count = logs.file_count.saturating_add(m.file_count);
            }
            let backups = measure_dir(&install_dir.join("backups"), &[]);
            let runtime = measure_dir(&install_dir.join("runtime"), &[]);
            let engine = measure_dir(&install_dir.join("engine"), &[]);
            (
                logs,
                backups,
                runtime,
                engine,
                Some(install_dir.to_string_lossy().into_owned()),
            )
        } else {
            (
                LocalDirMetric::default(),
                LocalDirMetric::default(),
                LocalDirMetric::default(),
                LocalDirMetric::default(),
                None,
            )
        };

    let total_bytes = attachment_preview_cache
        .bytes
        .saturating_add(favicon_cache.bytes)
        .saturating_add(other_client_cache.bytes)
        .saturating_add(draft_and_staging.bytes)
        .saturating_add(client_logs.bytes)
        .saturating_add(local_service_logs.bytes)
        .saturating_add(local_backups.bytes)
        .saturating_add(local_runtime.bytes)
        .saturating_add(local_engine.bytes);

    DesktopStorageSummaryView {
        attachment_preview_cache,
        favicon_cache,
        other_client_cache,
        draft_and_staging,
        client_logs,
        local_installed: roots.local_installed,
        local_install_dir,
        local_service_logs,
        local_backups,
        local_runtime,
        local_engine,
        total_bytes,
    }
}

fn execute_cleanup(
    roots: &StorageRoots,
    scope: &str,
    retain_days: Option<u32>,
) -> DesktopResult<DesktopStorageCleanupReport> {
    let mut deleted_files = 0u64;
    let mut truncated_files = 0u64;
    let mut freed_bytes = 0u64;

    match scope {
        "attachment_cache" => {
            let cutoff = retain_days.map(|d| {
                SystemTime::now()
                    .checked_sub(Duration::from_secs(u64::from(d).saturating_mul(86_400)))
                    .unwrap_or(SystemTime::UNIX_EPOCH)
            });
            let open_asset_dir = roots.app_cache_dir.join("open-asset");
            let (d, b) = purge_dir_contents(&open_asset_dir, &[], cutoff);
            deleted_files = deleted_files.saturating_add(d);
            freed_bytes = freed_bytes.saturating_add(b);
        }
        "client_cache" => {
            let open_asset_dir = roots.app_cache_dir.join("open-asset");
            let favicons_dir = roots.app_cache_dir.join("link-favicons");
            let (d1, b1) = purge_dir_contents(&favicons_dir, &[], None);
            let (d2, b2) =
                purge_dir_contents(&roots.app_cache_dir, &[open_asset_dir, favicons_dir], None);
            deleted_files = deleted_files.saturating_add(d1).saturating_add(d2);
            freed_bytes = freed_bytes.saturating_add(b1).saturating_add(b2);
        }
        "logs" => {
            let cutoff = retain_days.map(|d| {
                SystemTime::now()
                    .checked_sub(Duration::from_secs(u64::from(d).saturating_mul(86_400)))
                    .unwrap_or(SystemTime::UNIX_EPOCH)
            });

            if let Some(log_dir) = roots.app_log_dir.as_deref() {
                let (d, b) = purge_dir_contents(log_dir, &[], cutoff);
                deleted_files = deleted_files.saturating_add(d);
                freed_bytes = freed_bytes.saturating_add(b);
            }

            if let Some(install_dir) = roots.local_install_dir.as_deref() {
                let logs_dir = install_dir.join("logs");
                let active_logs = [
                    logs_dir.join("daemon.log"),
                    logs_dir.join("postgres.log"),
                    install_dir.join("update.log"),
                    install_dir.join("update-events.jsonl"),
                ];

                // Active append-only logs are safely truncated in place so open process FDs stay valid.
                for path in &active_logs {
                    if let Some(freed) = truncate_if_eligible(path, cutoff) {
                        truncated_files = truncated_files.saturating_add(1);
                        freed_bytes = freed_bytes.saturating_add(freed);
                    }
                }

                // Other rotated/bootstrap logs in `<install_dir>/logs` can be removed directly.
                let (d, b) = purge_dir_contents(&logs_dir, &active_logs, cutoff);
                deleted_files = deleted_files.saturating_add(d);
                freed_bytes = freed_bytes.saturating_add(b);
            }
        }
        _ => {
            return Err(DesktopError::invalid_input("Unsupported cleanup scope"));
        }
    }

    Ok(DesktopStorageCleanupReport {
        ok: true,
        scope: scope.to_owned(),
        deleted_files,
        truncated_files,
        freed_bytes,
    })
}

fn measure_single_file(path: &Path) -> LocalDirMetric {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return LocalDirMetric::default();
    };
    if meta.is_file() && !meta.file_type().is_symlink() {
        LocalDirMetric {
            bytes: meta.len(),
            file_count: 1,
        }
    } else {
        LocalDirMetric::default()
    }
}

fn measure_dir(root: &Path, exclude: &[PathBuf]) -> LocalDirMetric {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return LocalDirMetric::default();
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return LocalDirMetric::default();
    }

    let mut total = LocalDirMetric::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if exclude.iter().any(|ex| path == *ex || path.starts_with(ex)) {
                continue;
            }
            let Ok(m) = fs::symlink_metadata(&path) else {
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                stack.push(path);
            } else if m.is_file() {
                total.bytes = total.bytes.saturating_add(m.len());
                total.file_count = total.file_count.saturating_add(1);
            }
        }
    }
    total
}

fn truncate_if_eligible(path: &Path, cutoff: Option<SystemTime>) -> Option<u64> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let len = meta.len();
    if len == 0 {
        return None;
    }
    if let Some(limit) = cutoff {
        match meta.modified() {
            Ok(modified) if modified >= limit => return None,
            Err(_) => return None,
            _ => {}
        }
    }
    let file = OpenOptions::new().write(true).open(path).ok()?;
    file.set_len(0).ok()?;
    Some(len)
}

fn purge_dir_contents(root: &Path, exclude: &[PathBuf], cutoff: Option<SystemTime>) -> (u64, u64) {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return (0, 0);
    }

    let mut deleted = 0u64;
    let mut freed = 0u64;
    let mut dirs_to_prune = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if exclude.iter().any(|ex| path == *ex || path.starts_with(ex)) {
                continue;
            }
            let Ok(m) = fs::symlink_metadata(&path) else {
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                dirs_to_prune.push(path.clone());
                stack.push(path);
                continue;
            }
            if !m.is_file() {
                continue;
            }
            if let Some(limit) = cutoff {
                match m.modified() {
                    Ok(modified) if modified >= limit => continue,
                    Err(_) => continue,
                    _ => {}
                }
            }
            let len = m.len();
            if fs::remove_file(&path).is_ok() {
                deleted = deleted.saturating_add(1);
                freed = freed.saturating_add(len);
            }
        }
    }

    // Remove now-empty subdirectories deepest-first while keeping `root` itself intact.
    dirs_to_prune.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
    for dir in dirs_to_prune {
        let _ = fs::remove_dir(dir);
    }

    (deleted, freed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_and_cleanup_handle_caches_and_active_logs_without_double_counting() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let data = tmp.path().join("data");
        let app_logs = tmp.path().join("app-logs");
        let install = tmp.path().join("install");

        fs::create_dir_all(cache.join("open-asset").join("slot1")).unwrap();
        fs::write(
            cache.join("open-asset").join("slot1").join("doc.pdf"),
            vec![1u8; 1000],
        )
        .unwrap();
        fs::create_dir_all(cache.join("link-favicons")).unwrap();
        fs::write(cache.join("link-favicons").join("icon.png"), vec![2u8; 400]).unwrap();
        fs::write(cache.join("updater.dmg"), vec![3u8; 600]).unwrap();

        fs::create_dir_all(data.join("chat-draft-attachments")).unwrap();
        fs::write(
            data.join("chat-draft-attachments").join("draft.bin"),
            vec![4u8; 300],
        )
        .unwrap();

        fs::create_dir_all(&app_logs).unwrap();
        fs::write(app_logs.join("desktop.log"), vec![5u8; 200]).unwrap();

        fs::create_dir_all(install.join("logs")).unwrap();
        fs::write(install.join("logs").join("daemon.log"), vec![6u8; 800]).unwrap();
        fs::write(
            install.join("logs").join("bootstrap-old.log"),
            vec![7u8; 250],
        )
        .unwrap();
        fs::write(install.join("update.log"), vec![8u8; 150]).unwrap();
        fs::create_dir_all(install.join("backups")).unwrap();
        fs::write(install.join("backups").join("pre.sql"), vec![9u8; 500]).unwrap();
        // `<install>/data` must NOT be counted here (owned by server API).
        fs::create_dir_all(install.join("data").join("postgres")).unwrap();
        fs::write(
            install.join("data").join("postgres").join("pg.bin"),
            vec![9u8; 9999],
        )
        .unwrap();

        let roots = StorageRoots {
            app_cache_dir: cache.clone(),
            app_data_dir: data.clone(),
            app_log_dir: Some(app_logs.clone()),
            local_install_dir: Some(install.clone()),
            local_installed: true,
        };

        let summary = compute_summary(&roots);
        assert_eq!(summary.attachment_preview_cache.bytes, 1000);
        assert_eq!(summary.favicon_cache.bytes, 400);
        assert_eq!(summary.other_client_cache.bytes, 600);
        assert_eq!(summary.draft_and_staging.bytes, 300);
        assert_eq!(summary.client_logs.bytes, 200);
        assert_eq!(summary.local_service_logs.bytes, 800 + 250 + 150);
        assert_eq!(summary.local_backups.bytes, 500);
        assert_eq!(
            summary.total_bytes,
            1000 + 400 + 600 + 300 + 200 + 1200 + 500
        );

        // Clean attachment preview cache with retention filter keeps fresh files.
        let r1_keep = execute_cleanup(&roots, "attachment_cache", Some(7)).unwrap();
        assert_eq!(r1_keep.deleted_files, 0);
        assert_eq!(r1_keep.freed_bytes, 0);
        assert_eq!(compute_summary(&roots).attachment_preview_cache.bytes, 1000);

        // Clean attachment preview cache completely.
        let r1 = execute_cleanup(&roots, "attachment_cache", None).unwrap();
        assert_eq!(r1.deleted_files, 1);
        assert_eq!(r1.freed_bytes, 1000);
        assert_eq!(compute_summary(&roots).attachment_preview_cache.bytes, 0);
        // Favicon cache still intact.
        assert_eq!(compute_summary(&roots).favicon_cache.bytes, 400);

        // Clean all logs: active daemon.log & update.log truncated (still exist at 0 bytes), bootstrap-old.log removed.
        let r2 = execute_cleanup(&roots, "logs", None).unwrap();
        assert_eq!(r2.truncated_files, 2);
        assert_eq!(r2.deleted_files, 2); // desktop.log + bootstrap-old.log
        assert_eq!(r2.freed_bytes, 800 + 150 + 250 + 200);
        assert!(install.join("logs").join("daemon.log").exists());
        assert_eq!(
            fs::metadata(install.join("logs").join("daemon.log"))
                .unwrap()
                .len(),
            0
        );
        assert!(!install.join("logs").join("bootstrap-old.log").exists());

        // Clean client cache: cleans favicon & updater cache, leaves drafts untouched.
        let r3 = execute_cleanup(&roots, "client_cache", None).unwrap();
        assert_eq!(r3.deleted_files, 2);
        assert_eq!(r3.freed_bytes, 1000);
        assert_eq!(compute_summary(&roots).draft_and_staging.bytes, 300);
    }
}
