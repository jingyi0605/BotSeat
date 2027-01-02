//! OS sandbox workspace measurement and safe artifact cleanup (`Spec 022.1`).
//!
//! Splits `<workspace_root>` into two mutually exclusive, deduplicated buckets using the
//! canonical rules in `botseat_core::storage_policy`:
//! - `runtime` (non-cleanable): per-bot `.botseat-home/` and protected runtime/toolchain dirs
//! - `artifacts` (cleanable): per-bot `workspace/` & `.botseat-tmp/` and root-level task outputs

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use botseat_core::storage_policy::{
    OsSandboxEntryKind, classify_os_sandbox_bot_child, classify_os_sandbox_top_entry,
    is_os_sandbox_bot_container_marker, is_os_sandbox_bot_id_dir_name,
    is_os_sandbox_runtime_top_dir_name,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OsSandboxDirStats {
    pub bytes: u64,
    pub files: u64,
}

impl OsSandboxDirStats {
    pub fn add_assign(&mut self, other: Self) {
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.files = self.files.saturating_add(other.files);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OsSandboxWorkspaceStats {
    /// Non-cleanable sandbox runtime, isolated home, and installed toolchain components.
    pub runtime: OsSandboxDirStats,
    /// Cleanable workspace task artifacts and temporary scratch files.
    pub artifacts: OsSandboxDirStats,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OsSandboxCleanupReport {
    pub deleted_files: u64,
    pub freed_bytes: u64,
}

fn canonicalize_excludes(exclude_prefixes: &[PathBuf]) -> Vec<PathBuf> {
    exclude_prefixes
        .iter()
        .map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect()
}

fn is_excluded(path: &Path, canonical_excludes: &[PathBuf]) -> bool {
    if canonical_excludes.is_empty() {
        return false;
    }
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    canonical_excludes
        .iter()
        .any(|prefix| canonical == *prefix || canonical.starts_with(prefix))
}

fn is_bot_container_dir(dir_name: &str, dir_path: &Path) -> bool {
    if is_os_sandbox_bot_id_dir_name(dir_name) {
        return true;
    }
    let Ok(entries) = fs::read_dir(dir_path) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if is_os_sandbox_bot_container_marker(name_str)
            && let Ok(meta) = fs::symlink_metadata(entry.path())
            && !meta.file_type().is_symlink()
            && meta.is_dir()
        {
            return true;
        }
    }
    false
}

fn measure_subtree_sync(root: &Path, canonical_excludes: &[PathBuf]) -> OsSandboxDirStats {
    if is_excluded(root, canonical_excludes) {
        return OsSandboxDirStats::default();
    }
    let Ok(meta) = fs::symlink_metadata(root) else {
        return OsSandboxDirStats::default();
    };
    if meta.file_type().is_symlink() {
        return OsSandboxDirStats::default();
    }
    if meta.is_file() {
        return OsSandboxDirStats {
            bytes: meta.len(),
            files: 1,
        };
    }
    if !meta.is_dir() {
        return OsSandboxDirStats::default();
    }

    let mut total = OsSandboxDirStats::default();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_excluded(&path, canonical_excludes) {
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
                total.files = total.files.saturating_add(1);
            }
        }
    }
    total
}

/// Measure `workspace_root` split into non-cleanable `runtime` and cleanable `artifacts`,
/// skipping symlinks and any `exclude_prefixes`.
pub fn measure_os_sandbox_workspace_sync(
    root: &Path,
    exclude_prefixes: &[PathBuf],
) -> OsSandboxWorkspaceStats {
    let canonical_excludes = canonicalize_excludes(exclude_prefixes);
    if is_excluded(root, &canonical_excludes) {
        return OsSandboxWorkspaceStats::default();
    }
    let Ok(root_meta) = fs::symlink_metadata(root) else {
        return OsSandboxWorkspaceStats::default();
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return OsSandboxWorkspaceStats::default();
    }

    let mut result = OsSandboxWorkspaceStats::default();
    let Ok(entries) = fs::read_dir(root) else {
        return result;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if is_excluded(&path, &canonical_excludes) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }

        let name_os = entry.file_name();
        let name = name_os.to_string_lossy();

        if meta.is_file() {
            result.artifacts.bytes = result.artifacts.bytes.saturating_add(meta.len());
            result.artifacts.files = result.artifacts.files.saturating_add(1);
            continue;
        }
        if !meta.is_dir() {
            continue;
        }

        if is_os_sandbox_runtime_top_dir_name(&name) {
            let stats = measure_subtree_sync(&path, &canonical_excludes);
            result.runtime.add_assign(stats);
        } else if is_bot_container_dir(&name, &path) {
            let Ok(children) = fs::read_dir(&path) else {
                continue;
            };
            for child in children.flatten() {
                let child_path = child.path();
                if is_excluded(&child_path, &canonical_excludes) {
                    continue;
                }
                let child_name_os = child.file_name();
                let child_name = child_name_os.to_string_lossy();
                let stats = measure_subtree_sync(&child_path, &canonical_excludes);
                match classify_os_sandbox_bot_child(&child_name) {
                    OsSandboxEntryKind::Runtime => result.runtime.add_assign(stats),
                    OsSandboxEntryKind::Artifacts => result.artifacts.add_assign(stats),
                }
            }
        } else {
            let stats = measure_subtree_sync(&path, &canonical_excludes);
            match classify_os_sandbox_top_entry(&name, true) {
                OsSandboxEntryKind::Runtime => result.runtime.add_assign(stats),
                OsSandboxEntryKind::Artifacts => result.artifacts.add_assign(stats),
            }
        }
    }

    result
}

fn purge_artifact_dir_sync(
    dir_root: &Path,
    canonical_excludes: &[PathBuf],
    cutoff: Option<SystemTime>,
    keep_dir_root: bool,
) -> OsSandboxCleanupReport {
    if is_excluded(dir_root, canonical_excludes) {
        return OsSandboxCleanupReport::default();
    }
    let Ok(meta) = fs::symlink_metadata(dir_root) else {
        return OsSandboxCleanupReport::default();
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return OsSandboxCleanupReport::default();
    }

    let mut report = OsSandboxCleanupReport::default();
    let mut dirs_to_prune = Vec::new();
    let mut stack = vec![dir_root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if is_excluded(&path, canonical_excludes) {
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
                report.deleted_files = report.deleted_files.saturating_add(1);
                report.freed_bytes = report.freed_bytes.saturating_add(len);
            }
        }
    }

    dirs_to_prune.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for dir in dirs_to_prune {
        let _ = fs::remove_dir(dir);
    }
    if !keep_dir_root {
        let _ = fs::remove_dir(dir_root);
    }

    report
}

/// Safely clean only `OsSandboxEntryKind::Artifacts` files inside `workspace_root`,
/// preserving all `Runtime` directories, symlinks, `exclude_prefixes`, and per-bot
/// `workspace/` + `.botseat-tmp/` empty directory skeletons.
pub fn cleanup_os_sandbox_artifacts_sync(
    root: &Path,
    exclude_prefixes: &[PathBuf],
    older_than_days: Option<u32>,
) -> OsSandboxCleanupReport {
    let canonical_excludes = canonicalize_excludes(exclude_prefixes);
    if is_excluded(root, &canonical_excludes) {
        return OsSandboxCleanupReport::default();
    }
    let Ok(root_meta) = fs::symlink_metadata(root) else {
        return OsSandboxCleanupReport::default();
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return OsSandboxCleanupReport::default();
    }

    let cutoff = older_than_days.filter(|&d| d > 0).map(|d| {
        SystemTime::now()
            .checked_sub(Duration::from_secs(u64::from(d).saturating_mul(86_400)))
            .unwrap_or(SystemTime::UNIX_EPOCH)
    });

    let mut report = OsSandboxCleanupReport::default();
    let Ok(entries) = fs::read_dir(root) else {
        return report;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if is_excluded(&path, &canonical_excludes) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }

        let name_os = entry.file_name();
        let name = name_os.to_string_lossy();

        if meta.is_file() {
            if let Some(limit) = cutoff {
                match meta.modified() {
                    Ok(modified) if modified >= limit => continue,
                    Err(_) => continue,
                    _ => {}
                }
            }
            let len = meta.len();
            if fs::remove_file(&path).is_ok() {
                report.deleted_files = report.deleted_files.saturating_add(1);
                report.freed_bytes = report.freed_bytes.saturating_add(len);
            }
            continue;
        }
        if !meta.is_dir() {
            continue;
        }

        if is_os_sandbox_runtime_top_dir_name(&name) {
            continue;
        }

        if is_bot_container_dir(&name, &path) {
            let Ok(children) = fs::read_dir(&path) else {
                continue;
            };
            for child in children.flatten() {
                let child_path = child.path();
                if is_excluded(&child_path, &canonical_excludes) {
                    continue;
                }
                let child_name_os = child.file_name();
                let child_name = child_name_os.to_string_lossy();
                if classify_os_sandbox_bot_child(&child_name) != OsSandboxEntryKind::Artifacts {
                    continue;
                }
                let Ok(cm) = fs::symlink_metadata(&child_path) else {
                    continue;
                };
                if cm.file_type().is_symlink() {
                    continue;
                }
                if cm.is_dir() {
                    let sub =
                        purge_artifact_dir_sync(&child_path, &canonical_excludes, cutoff, true);
                    report.deleted_files = report.deleted_files.saturating_add(sub.deleted_files);
                    report.freed_bytes = report.freed_bytes.saturating_add(sub.freed_bytes);
                }
            }
        } else if classify_os_sandbox_top_entry(&name, true) == OsSandboxEntryKind::Artifacts {
            let sub = purge_artifact_dir_sync(&path, &canonical_excludes, cutoff, false);
            report.deleted_files = report.deleted_files.saturating_add(sub.deleted_files);
            report.freed_bytes = report.freed_bytes.saturating_add(sub.freed_bytes);
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_cleans_per_bot_and_shared_sandbox_without_touching_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // 1. Per-bot OS sandbox directory
        let bot_dir = root.join("0195f7a2-7b4d-7c89-b1e2-1234567890ab");
        fs::create_dir_all(bot_dir.join(".botseat-home").join(".config")).unwrap();
        fs::write(
            bot_dir
                .join(".botseat-home")
                .join(".config")
                .join("profile"),
            vec![1u8; 1000],
        )
        .unwrap();
        fs::create_dir_all(bot_dir.join("workspace").join("reports")).unwrap();
        fs::write(
            bot_dir.join("workspace").join("reports").join("out.docx"),
            vec![2u8; 2500],
        )
        .unwrap();
        fs::create_dir_all(bot_dir.join(".botseat-tmp")).unwrap();
        fs::write(
            bot_dir.join(".botseat-tmp").join("scratch.tmp"),
            vec![3u8; 500],
        )
        .unwrap();

        // 2. Shared/migrated workspace layout entries (including runtime dirs containing a `workspace/` subdir)
        fs::create_dir_all(root.join("tools").join("workspace")).unwrap();
        fs::write(root.join("tools").join("cli.bin"), vec![4u8; 4000]).unwrap();
        fs::write(
            root.join("tools").join("workspace").join("keep.txt"),
            vec![4u8; 1000],
        )
        .unwrap();
        fs::create_dir_all(root.join("node_modules").join("workspace")).unwrap();
        fs::write(
            root.join("node_modules").join("workspace").join("keep.js"),
            vec![4u8; 500],
        )
        .unwrap();
        fs::create_dir_all(root.join("musicdl-venv")).unwrap();
        fs::write(root.join("musicdl-venv").join("py.so"), vec![5u8; 3000]).unwrap();
        fs::create_dir_all(root.join("generated-images")).unwrap();
        fs::write(
            root.join("generated-images").join("img.png"),
            vec![6u8; 1500],
        )
        .unwrap();
        fs::write(root.join("core.12345"), vec![7u8; 800]).unwrap();

        // 3. Excluded sibling/nested path
        let excluded = root.join("excluded-assets");
        fs::create_dir_all(&excluded).unwrap();
        fs::write(excluded.join("keep.bin"), vec![8u8; 9999]).unwrap();

        let stats = measure_os_sandbox_workspace_sync(root, std::slice::from_ref(&excluded));
        assert_eq!(stats.runtime.bytes, 1000 + 4000 + 1000 + 500 + 3000);
        assert_eq!(stats.runtime.files, 5);
        assert_eq!(stats.artifacts.bytes, 2500 + 500 + 1500 + 800);
        assert_eq!(stats.artifacts.files, 4);

        // Cleaning with 30-day filter or huge u32::MAX preserves brand-new files (no underflow).
        let noop =
            cleanup_os_sandbox_artifacts_sync(root, std::slice::from_ref(&excluded), Some(30));
        assert_eq!(noop.deleted_files, 0);
        assert_eq!(noop.freed_bytes, 0);
        let noop_huge = cleanup_os_sandbox_artifacts_sync(
            root,
            std::slice::from_ref(&excluded),
            Some(u32::MAX),
        );
        assert_eq!(noop_huge.deleted_files, 0);
        assert_eq!(noop_huge.freed_bytes, 0);

        // Cleaning all artifacts deletes ONLY artifacts, keeping runtime + excluded + bot skeleton dirs.
        let report = cleanup_os_sandbox_artifacts_sync(root, std::slice::from_ref(&excluded), None);
        assert_eq!(report.deleted_files, 4);
        assert_eq!(report.freed_bytes, 2500 + 500 + 1500 + 800);

        let after = measure_os_sandbox_workspace_sync(root, std::slice::from_ref(&excluded));
        assert_eq!(after.runtime.bytes, 1000 + 4000 + 1000 + 500 + 3000);
        assert_eq!(after.runtime.files, 5);
        assert_eq!(after.artifacts.bytes, 0);
        assert_eq!(after.artifacts.files, 0);

        // Verify skeleton directories, runtime dirs with `workspace/`, and excluded assets remain intact.
        assert!(bot_dir.join("workspace").is_dir());
        assert!(bot_dir.join(".botseat-tmp").is_dir());
        assert!(
            bot_dir
                .join(".botseat-home")
                .join(".config")
                .join("profile")
                .is_file()
        );
        assert!(
            root.join("tools")
                .join("workspace")
                .join("keep.txt")
                .is_file()
        );
        assert!(
            root.join("node_modules")
                .join("workspace")
                .join("keep.js")
                .is_file()
        );
        assert!(root.join("tools").join("cli.bin").is_file());
        assert!(root.join("musicdl-venv").join("py.so").is_file());
        assert!(excluded.join("keep.bin").is_file());
        assert!(!root.join("generated-images").exists());
    }
}
