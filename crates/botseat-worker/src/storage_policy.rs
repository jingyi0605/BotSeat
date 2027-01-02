//! Periodic server-side automatic storage cleanup driven by `StoragePolicySettings`
//! (`system_settings(namespace = 'storage_policy')`, `Spec 022.1`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration as StdDuration, SystemTime};

use botseat_db::storage_cleanup::{
    delete_unreferenced_asset_rows, prune_server_logs, strip_chat_attachments,
};
use botseat_db::{DbError, IdentityRepo, LibraryRepo};
use botseat_os_sandbox::cleanup_os_sandbox_artifacts_sync;
use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;
use tracing::info;

/// Grace window (10 minutes) before removing unindexed disk blobs or `.tmp` staging files.
const ORPHAN_DISK_GRACE_SECS: u64 = 600;

/// Optional server disk directories inspected during automatic storage cleanup.
#[derive(Debug, Clone, Default)]
pub struct StorageAutoCleanupPaths {
    pub asset_root: Option<PathBuf>,
    pub plugin_media_root: Option<PathBuf>,
    pub workspace_root: Option<PathBuf>,
    pub exclude_from_workspace: Vec<PathBuf>,
}

/// Summary produced by a single pass of `run_storage_auto_cleanup_once`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageAutoCleanupReport {
    pub purged_library_entries: u64,
    pub deleted_log_rows: u64,
    pub cleared_chat_messages: u64,
    pub deleted_chat_library_entries: u64,
    pub deleted_plugin_media_files: u64,
    pub deleted_orphan_assets: u64,
    pub deleted_temp_files: u64,
    pub deleted_sandbox_files: u64,
    pub freed_bytes: u64,
}

/// Run one complete automatic storage cleanup pass according to the persisted
/// `system_settings(namespace = 'storage_policy')` policy at timestamp `now`.
pub async fn run_storage_auto_cleanup_once(
    pool: &PgPool,
    paths: &StorageAutoCleanupPaths,
    now: DateTime<Utc>,
) -> Result<StorageAutoCleanupReport, DbError> {
    let (policy, _) = IdentityRepo::new(pool.clone())
        .load_storage_policy()
        .await?;
    let mut report = StorageAutoCleanupReport::default();

    // 1. Expired trashed & archived library entries (respects `trashRetentionDays` + `archive_purge_at`).
    let lib_report = LibraryRepo::new(pool.clone())
        .purge_expired_trashed_entries_with_fallback(now, policy.trash_retention_days)
        .await?;
    report.purged_library_entries = lib_report.deleted_entries;
    if let Some(root) = paths.asset_root.as_deref() {
        for rel_path in &lib_report.deleted_asset_paths {
            let candidate = root.join(rel_path);
            if let Ok(meta) = tokio::fs::metadata(&candidate).await {
                let len = meta.len();
                if tokio::fs::remove_file(&candidate).await.is_ok() {
                    report.freed_bytes = report.freed_bytes.saturating_add(len);
                }
            }
        }
    }

    // 2. Historical server events, finished jobs, plugin logs, and routine executions.
    if let Some(log_days) = policy.log_retention_days {
        let cutoff = now - Duration::days(i64::from(log_days));
        let log_res = prune_server_logs(pool, Some(cutoff)).await?;
        report.deleted_log_rows = log_res.total_deleted_rows;
    }

    // 3. Expired unpinned chat attachments & external plugin media.
    if let Some(chat_days) = policy.chat_attachment_retention_days {
        let cutoff = now - Duration::days(i64::from(chat_days));
        let strip_res = strip_chat_attachments(pool, None, Some(cutoff)).await?;
        report.cleared_chat_messages = strip_res.cleared_message_count;
        report.deleted_chat_library_entries = strip_res.deleted_library_entries;

        if let Some(pm_root) = paths.plugin_media_root.clone() {
            let (pm_files, pm_bytes) = tokio::task::spawn_blocking(move || {
                purge_directory_files_older_than_days_sync(&pm_root, chat_days)
            })
            .await
            .unwrap_or((0, 0));
            report.deleted_plugin_media_files = pm_files;
            report.freed_bytes = report.freed_bytes.saturating_add(pm_bytes);
        }
    }

    // 4. Orphan assets & stale `.tmp` upload leftovers (enforce 10-minute grace window so
    //    newly uploaded in-flight assets are never reclaimed before their message/entry commits).
    if policy.auto_clean_orphan_assets || report.cleared_chat_messages > 0 {
        let orphan_cutoff = now - Duration::seconds(ORPHAN_DISK_GRACE_SECS as i64);
        let orphan_shas = delete_unreferenced_asset_rows(pool, Some(orphan_cutoff)).await?;
        for sha in orphan_shas {
            report.deleted_orphan_assets = report.deleted_orphan_assets.saturating_add(1);
            if let Some(asset_root) = paths.asset_root.as_deref()
                && sha.len() >= 2
            {
                let blob_path = asset_root.join(&sha[..2]).join(&sha);
                let disk_len = tokio::fs::metadata(&blob_path).await.ok().map(|m| m.len());
                if tokio::fs::remove_file(&blob_path).await.is_ok()
                    && let Some(len) = disk_len
                {
                    report.freed_bytes = report.freed_bytes.saturating_add(len);
                }
            }
        }

        if let Some(asset_root) = paths.asset_root.clone() {
            let known_shas: HashSet<String> = sqlx::query_scalar("SELECT sha256 FROM assets")
                .fetch_all(pool)
                .await?
                .into_iter()
                .collect();
            let (disk_orphans, disk_orphan_bytes, temp_files, temp_bytes) =
                tokio::task::spawn_blocking(move || {
                    purge_asset_disk_leftovers_sync(&asset_root, &known_shas)
                })
                .await
                .unwrap_or((0, 0, 0, 0));
            report.deleted_orphan_assets =
                report.deleted_orphan_assets.saturating_add(disk_orphans);
            report.deleted_temp_files = temp_files;
            report.freed_bytes = report
                .freed_bytes
                .saturating_add(disk_orphan_bytes)
                .saturating_add(temp_bytes);
        }
    }

    // 5. OS sandbox workspace generated artifacts (strictly skips protected runtime components).
    if let Some(sandbox_days) = policy.sandbox_artifact_retention_days
        && let Some(ws_root) = paths.workspace_root.clone()
    {
        let mut excludes = paths.exclude_from_workspace.clone();
        if let Some(ref p) = paths.asset_root {
            excludes.push(p.clone());
        }
        if let Some(ref p) = paths.plugin_media_root {
            excludes.push(p.clone());
        }
        let sandbox_res = tokio::task::spawn_blocking(move || {
            cleanup_os_sandbox_artifacts_sync(&ws_root, &excludes, Some(sandbox_days))
        })
        .await
        .unwrap_or_default();
        report.deleted_sandbox_files = sandbox_res.deleted_files;
        report.freed_bytes = report.freed_bytes.saturating_add(sandbox_res.freed_bytes);
    }

    if report.purged_library_entries > 0
        || report.deleted_log_rows > 0
        || report.cleared_chat_messages > 0
        || report.deleted_orphan_assets > 0
        || report.deleted_temp_files > 0
        || report.deleted_plugin_media_files > 0
        || report.deleted_sandbox_files > 0
    {
        info!(
            purged_library_entries = report.purged_library_entries,
            deleted_log_rows = report.deleted_log_rows,
            cleared_chat_messages = report.cleared_chat_messages,
            deleted_orphan_assets = report.deleted_orphan_assets,
            deleted_temp_files = report.deleted_temp_files,
            deleted_plugin_media_files = report.deleted_plugin_media_files,
            deleted_sandbox_files = report.deleted_sandbox_files,
            freed_bytes = report.freed_bytes,
            "Completed scheduled storage policy auto-cleanup pass"
        );
    }

    Ok(report)
}

fn is_sha256_hex(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_sha256_shard(name: &str) -> bool {
    name.len() == 2 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

fn purge_directory_files_before_sync(root: &Path, cutoff_sys: Option<SystemTime>) -> (u64, u64) {
    let Ok(meta) = std::fs::symlink_metadata(root) else {
        return (0, 0);
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return (0, 0);
    }

    let mut deleted_files = 0u64;
    let mut freed_bytes = 0u64;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(m) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                stack.push(path);
                continue;
            }
            if !m.is_file() {
                continue;
            }
            if let Some(cutoff) = cutoff_sys {
                match m.modified() {
                    Ok(modified) if modified >= cutoff => continue,
                    Err(_) => continue,
                    _ => {}
                }
            }
            let len = m.len();
            if std::fs::remove_file(&path).is_ok() {
                deleted_files = deleted_files.saturating_add(1);
                freed_bytes = freed_bytes.saturating_add(len);
            }
        }
    }

    (deleted_files, freed_bytes)
}

fn purge_directory_files_older_than_days_sync(root: &Path, older_than_days: u32) -> (u64, u64) {
    let cutoff = SystemTime::now()
        .checked_sub(StdDuration::from_secs(
            u64::from(older_than_days).saturating_mul(86_400),
        ))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    purge_directory_files_before_sync(root, Some(cutoff))
}

fn purge_asset_disk_leftovers_sync(
    asset_root: &Path,
    remaining_shas: &HashSet<String>,
) -> (u64, u64, u64, u64) {
    let grace_cutoff =
        SystemTime::now().checked_sub(StdDuration::from_secs(ORPHAN_DISK_GRACE_SECS));
    let mut disk_orphans = 0u64;
    let mut disk_orphan_bytes = 0u64;

    if let Ok(entries) = std::fs::read_dir(asset_root) {
        for shard in entries.flatten() {
            let shard_name = shard.file_name();
            let Some(shard_str) = shard_name.to_str() else {
                continue;
            };
            if !is_sha256_shard(shard_str) {
                continue;
            }
            let shard_path = shard.path();
            let Ok(shard_meta) = std::fs::symlink_metadata(&shard_path) else {
                continue;
            };
            if shard_meta.file_type().is_symlink() || !shard_meta.is_dir() {
                continue;
            }
            if let Ok(blobs) = std::fs::read_dir(&shard_path) {
                for blob in blobs.flatten() {
                    let blob_name = blob.file_name();
                    let Some(blob_str) = blob_name.to_str() else {
                        continue;
                    };
                    if !is_sha256_hex(blob_str) || remaining_shas.contains(blob_str) {
                        continue;
                    }
                    let path = blob.path();
                    let Ok(bm) = std::fs::symlink_metadata(&path) else {
                        continue;
                    };
                    if !bm.is_file() || bm.file_type().is_symlink() {
                        continue;
                    }
                    if let Some(cutoff) = grace_cutoff {
                        match bm.modified() {
                            Ok(modified) if modified >= cutoff => continue,
                            Err(_) => continue,
                            _ => {}
                        }
                    }
                    if std::fs::remove_file(&path).is_ok() {
                        disk_orphans = disk_orphans.saturating_add(1);
                        disk_orphan_bytes = disk_orphan_bytes.saturating_add(bm.len());
                    }
                }
            }
        }
    }

    let tmp_dir = asset_root.join(".tmp");
    let (deleted_temp_files, temp_bytes) =
        purge_directory_files_before_sync(&tmp_dir, grace_cutoff);

    (
        disk_orphans,
        disk_orphan_bytes,
        deleted_temp_files,
        temp_bytes,
    )
}
