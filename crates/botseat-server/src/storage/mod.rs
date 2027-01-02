//! Storage usage summary and targeted cleanup endpoints (`Spec 022`).
//!
//! Covers server-side PostgreSQL tables (partitioned by category without double-counting),
//! server disk directories (`asset_root`, `plugin_media_root`, `voice_models_dir`,
//! `plugin_state_root`, `workspace_root`), and safe cleanup for bot data, attachments, and logs.

pub mod cleanup;
pub mod settings;
pub mod summary;

use std::path::{Path, PathBuf};

use axum::Router;
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::state::AppState;

/// Mount `/api/storage/*` routes onto the main API router.
pub fn mount_storage_routes(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/api/storage/summary", get(summary::get_storage_summary))
        .route(
            "/api/storage/settings",
            get(settings::get_storage_settings).put(settings::update_storage_settings),
        )
        .route("/api/storage/cleanup/bots", post(cleanup::cleanup_bots))
        .route(
            "/api/storage/cleanup/attachments",
            post(cleanup::cleanup_attachments),
        )
        .route("/api/storage/cleanup/logs", post(cleanup::cleanup_logs))
        .route(
            "/api/storage/cleanup/sandbox",
            post(cleanup::cleanup_sandbox),
        )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageBreakdownItem {
    pub key: String,
    pub bytes: u64,
    pub item_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageCategoryView {
    pub id: String,
    pub bytes: u64,
    pub item_count: u64,
    pub cleanable: bool,
    pub breakdown: Vec<StorageBreakdownItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotStorageItem {
    pub bot_id: Uuid,
    pub name: String,
    pub message_count: u64,
    pub run_count: u64,
    pub memory_count: u64,
    pub attachment_count: u64,
    pub attachment_bytes: u64,
    pub estimated_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentsStorageSummary {
    pub total_asset_count: u64,
    pub total_asset_bytes: u64,
    pub orphan_asset_count: u64,
    pub orphan_asset_bytes: u64,
    pub chat_attachment_count: u64,
    pub chat_attachment_bytes: u64,
    pub plugin_media_count: u64,
    pub plugin_media_bytes: u64,
    pub temp_upload_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogsStorageSummary {
    pub event_count: u64,
    pub finished_job_count: u64,
    pub plugin_log_count: u64,
    pub routine_execution_count: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxStorageSummary {
    pub runtime_bytes: u64,
    pub runtime_file_count: u64,
    pub artifact_bytes: u64,
    pub artifact_file_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageSummaryView {
    pub generated_at: DateTime<Utc>,
    pub total_bytes: u64,
    pub database_total_bytes: u64,
    pub categories: Vec<StorageCategoryView>,
    pub bots: Vec<BotStorageItem>,
    pub attachments_summary: AttachmentsStorageSummary,
    pub logs_summary: LogsStorageSummary,
    #[serde(default)]
    pub sandbox_summary: SandboxStorageSummary,
}

#[derive(Debug, Clone, Default, Copy, PartialEq, Eq)]
pub(crate) struct DirStats {
    pub bytes: u64,
    pub files: u64,
}

/// Recursively measure a directory's total regular-file bytes and count while skipping symlinks
/// and ignoring missing/unreadable entries.
pub(crate) fn measure_dir_sync(root: &Path) -> DirStats {
    measure_dir_excluding_sync(root, &[])
}

/// Recursively measure a directory while skipping symlinks and any excluded canonical/direct subpaths.
pub(crate) fn measure_dir_excluding_sync(root: &Path, exclude_prefixes: &[PathBuf]) -> DirStats {
    let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let canonical_excludes: Vec<PathBuf> = exclude_prefixes
        .iter()
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect();

    if canonical_excludes
        .iter()
        .any(|prefix| canonical_root == *prefix || canonical_root.starts_with(prefix))
    {
        return DirStats::default();
    }

    let Ok(meta) = std::fs::symlink_metadata(root) else {
        return DirStats::default();
    };
    if meta.file_type().is_symlink() {
        return DirStats::default();
    }
    if meta.is_file() {
        return DirStats {
            bytes: meta.len(),
            files: 1,
        };
    }
    if !meta.is_dir() {
        return DirStats::default();
    }

    let mut total = DirStats::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let canonical_path = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if canonical_excludes
                .iter()
                .any(|prefix| canonical_path == *prefix || canonical_path.starts_with(prefix))
            {
                continue;
            }
            let Ok(m) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                stack.push(path);
            } else if m.is_file() {
                total.bytes = total.bytes.saturating_add(m.len());
                total.files = total.files.saturating_add(1);
            }
        }
    }
    total
}

/// Returns true if `name` is a 64-character lowercase/uppercase hex SHA-256 blob filename.
pub(crate) fn is_sha256_hex(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Returns true if `name` is a 2-character hex shard directory under `asset_root`.
pub(crate) fn is_sha256_shard(name: &str) -> bool {
    name.len() == 2 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measure_dir_skips_excluded_prefixes_and_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.bin"), vec![0u8; 128]).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("sub").join("b.bin"), vec![1u8; 256]).unwrap();

        let all = measure_dir_sync(root);
        assert_eq!(all.bytes, 384);
        assert_eq!(all.files, 2);

        let excl = measure_dir_excluding_sync(root, &[root.join("sub")]);
        assert_eq!(excl.bytes, 128);
        assert_eq!(excl.files, 1);

        let missing = measure_dir_sync(&root.join("does-not-exist"));
        assert_eq!(missing.bytes, 0);
        assert_eq!(missing.files, 0);
    }
}
