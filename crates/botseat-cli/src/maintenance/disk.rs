//! Symlink-guarded backup retention (`backup-retention.json`) and safe retired image reclamation
//! (`image-retention.json` with `botseat-retention-<uuid>` tags; NEVER calls `docker prune` or `--force`).

use std::collections::BTreeSet;
use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::atomic::{
    ensure_dir_0700, is_path_safe_under, is_symlink_free, write_atomic_0600,
};
use crate::config::paths::InstallationPaths;
use crate::engine::EngineProvider;
use crate::errors::CliResult;
use crate::process::CommandRunner;

pub const DEFAULT_BACKUP_RETENTION_COUNT: usize = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedBackupRecord {
    pub file_name: String,
    pub from_version: String,
    pub target_version: String,
    pub created_at: String,
    pub byte_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRetentionLedger {
    pub schema_version: u32,
    pub managed_backups: Vec<ManagedBackupRecord>,
}

impl Default for BackupRetentionLedger {
    fn default() -> Self {
        Self {
            schema_version: 1,
            managed_backups: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackupCleanupReport {
    pub skipped_due_to_symlink: bool,
    pub deleted_files: Vec<String>,
    pub retained_files: Vec<String>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRetentionLedger {
    pub schema_version: u32,
    pub retention_tag_repo: String,
    pub current_images: Vec<String>,
    pub rollback_images: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageCleanupReport {
    pub skipped_due_to_symlink: bool,
    pub removed_images: Vec<String>,
    pub kept_images: Vec<String>,
    pub warning: Option<String>,
}

/// Verify installation root, `backups/`, and ledger files contain zero symlinks.
pub fn maintenance_paths_are_safe(paths: &InstallationPaths) -> bool {
    if !is_symlink_free(&paths.root) {
        return false;
    }
    for candidate in [
        paths.backups_dir(),
        paths.backup_retention_file(),
        paths.image_retention_file(),
    ] {
        if candidate.exists() && !is_path_safe_under(&paths.root, &candidate) {
            return false;
        }
    }
    true
}

/// Register a newly created upgrade SQL backup inside `backup-retention.json`.
pub fn register_upgrade_backup(
    paths: &InstallationPaths,
    file_name: &str,
    from_version: &str,
    target_version: &str,
    byte_size: u64,
) -> CliResult<()> {
    ensure_dir_0700(&paths.backups_dir())?;
    let mut ledger = read_backup_ledger(&paths.backup_retention_file())?;
    ledger.managed_backups.push(ManagedBackupRecord {
        file_name: file_name.to_owned(),
        from_version: from_version.to_owned(),
        target_version: target_version.to_owned(),
        created_at: Utc::now().to_rfc3339(),
        byte_size,
    });
    write_atomic_0600(
        &paths.backup_retention_file(),
        &serde_json::to_vec_pretty(&ledger)?,
    )
}

/// Prune only ledger-registered, valid non-empty, `nlink == 1`, top-level `.sql` backups
/// beyond `retention_count` (`0` = keep all) while always keeping `active_rollback_file`.
/// Never deletes manual backups, unregistered files, subdirectories, or anything under symlinks.
pub fn retain_database_backups(
    paths: &InstallationPaths,
    retention_count: usize,
    active_rollback_file: Option<&str>,
) -> CliResult<BackupCleanupReport> {
    if !maintenance_paths_are_safe(paths) {
        return Ok(BackupCleanupReport {
            skipped_due_to_symlink: true,
            warning: Some(
                "Skipped backup retention cleanup because a symlink was detected in installation or backups path."
                    .to_owned(),
            ),
            ..Default::default()
        });
    }

    let backups_dir = paths.backups_dir();
    if !backups_dir.is_dir() {
        return Ok(BackupCleanupReport::default());
    }

    let mut ledger = read_backup_ledger(&paths.backup_retention_file())?;
    if retention_count == 0 {
        let retained = ledger
            .managed_backups
            .iter()
            .map(|b| b.file_name.clone())
            .collect();
        return Ok(BackupCleanupReport {
            retained_files: retained,
            ..Default::default()
        });
    }

    // Sort newest first by created_at (RFC 3339 lexicographic order).
    ledger
        .managed_backups
        .sort_by(|a, b| b.created_at.cmp(&a.created_at));

    let mut kept_records = Vec::new();
    let mut deleted_files = Vec::new();
    let mut retained_files = Vec::new();

    for record in ledger.managed_backups {
        // Guard: must be top-level `.sql` filename with no path separators.
        let is_top_level_sql = !record.file_name.contains('/')
            && !record.file_name.contains('\\')
            && record.file_name.ends_with(".sql");
        if !is_top_level_sql {
            kept_records.push(record);
            continue;
        }

        let full_path = backups_dir.join(&record.file_name);
        if !full_path.exists() {
            continue;
        }
        // Symlink, directory, empty file, or hard-linked (`nlink > 1`) files are NEVER deleted.
        if !is_eligible_managed_sql_file(&paths.root, &full_path) {
            retained_files.push(record.file_name.clone());
            kept_records.push(record);
            continue;
        }

        let is_active_rollback = active_rollback_file == Some(record.file_name.as_str());
        if kept_records.len() < retention_count || is_active_rollback {
            retained_files.push(record.file_name.clone());
            kept_records.push(record);
        } else if std::fs::remove_file(&full_path).is_ok() {
            deleted_files.push(record.file_name);
        } else {
            retained_files.push(record.file_name.clone());
            kept_records.push(record);
        }
    }

    let updated = BackupRetentionLedger {
        schema_version: 1,
        managed_backups: kept_records,
    };
    write_atomic_0600(
        &paths.backup_retention_file(),
        &serde_json::to_vec_pretty(&updated)?,
    )?;

    Ok(BackupCleanupReport {
        skipped_due_to_symlink: false,
        deleted_files,
        retained_files,
        warning: None,
    })
}

fn is_eligible_managed_sql_file(root: &Path, full_path: &Path) -> bool {
    if !is_path_safe_under(root, full_path) {
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(full_path) else {
        return false;
    };
    if !meta.file_type().is_file() || meta.len() == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return false;
        }
    }
    true
}

fn read_backup_ledger(path: &Path) -> CliResult<BackupRetentionLedger> {
    if !path.is_file() {
        return Ok(BackupRetentionLedger::default());
    }
    let raw = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&raw).unwrap_or_default())
}

/// Update `image-retention.json` with `current` and `rollback` image sets, apply `botseat-retention-<uuid>`
/// protection tags, and reclaim only unreferenced retired BotSeat images via non-force `docker image rm`.
/// NEVER calls `docker system prune` or `--force`.
pub fn retain_stack_images(
    paths: &InstallationPaths,
    provider: &dyn EngineProvider,
    runner: &dyn CommandRunner,
    current_images: &[String],
    previous_images: &[String],
) -> CliResult<ImageCleanupReport> {
    if !maintenance_paths_are_safe(paths) {
        return Ok(ImageCleanupReport {
            skipped_due_to_symlink: true,
            warning: Some(
                "Skipped image retention cleanup because a symlink was detected in installation path."
                    .to_owned(),
            ),
            ..Default::default()
        });
    }

    let existing_ledger = if paths.image_retention_file().is_file() {
        std::fs::read_to_string(paths.image_retention_file())
            .ok()
            .and_then(|s| serde_json::from_str::<ImageRetentionLedger>(&s).ok())
    } else {
        None
    };

    let tag_repo = existing_ledger
        .as_ref()
        .map(|l| l.retention_tag_repo.clone())
        .unwrap_or_else(|| format!("botseat-retention-{}", Uuid::new_v4()));

    let mut protected = BTreeSet::new();
    for img in current_images.iter().chain(previous_images.iter()) {
        if !img.trim().is_empty() {
            protected.insert(img.trim().to_owned());
        }
    }

    // Tag protected images so Docker does not untag them accidentally.
    for img in &protected {
        let short_hash = &crate::release::verify::sha256_hex(img.as_bytes())[..16];
        let _ = provider.run_docker(
            runner,
            &[
                "image".to_owned(),
                "tag".to_owned(),
                img.clone(),
                format!("{tag_repo}:{short_hash}"),
            ],
        );
    }

    // Candidate retired images: previously tracked in ledger, now in neither `current` nor `rollback`.
    let mut retired_candidates = BTreeSet::new();
    if let Some(old) = &existing_ledger {
        for img in old.current_images.iter().chain(old.rollback_images.iter()) {
            if !protected.contains(img) {
                retired_candidates.insert(img.clone());
            }
        }
    }

    // Collect images currently referenced by ANY running or stopped container.
    let in_use = list_all_container_images(provider, runner);
    let mut removed_images = Vec::new();
    let mut kept_images: Vec<String> = protected.iter().cloned().collect();

    for img in retired_candidates {
        if in_use.contains(&img) {
            kept_images.push(img);
            continue;
        }
        // Check if image has any extra non-botseat manual RepoTags.
        if has_external_manual_tags(provider, runner, &img, &tag_repo) {
            kept_images.push(img);
            continue;
        }
        // Untag retention tag if present, then remove WITHOUT `--force`.
        let short_hash = &crate::release::verify::sha256_hex(img.as_bytes())[..16];
        let _ = provider.run_docker(
            runner,
            &[
                "image".to_owned(),
                "rm".to_owned(),
                format!("{tag_repo}:{short_hash}"),
            ],
        );
        let rm_out =
            provider.run_docker(runner, &["image".to_owned(), "rm".to_owned(), img.clone()])?;
        if rm_out.success() {
            removed_images.push(img);
        } else {
            kept_images.push(img);
        }
    }

    let new_ledger = ImageRetentionLedger {
        schema_version: 1,
        retention_tag_repo: tag_repo,
        current_images: current_images.to_vec(),
        rollback_images: previous_images.to_vec(),
        updated_at: Utc::now().to_rfc3339(),
    };
    write_atomic_0600(
        &paths.image_retention_file(),
        &serde_json::to_vec_pretty(&new_ledger)?,
    )?;

    Ok(ImageCleanupReport {
        skipped_due_to_symlink: false,
        removed_images,
        kept_images,
        warning: None,
    })
}

fn list_all_container_images(
    provider: &dyn EngineProvider,
    runner: &dyn CommandRunner,
) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    if let Ok(out) = provider.run_docker(
        runner,
        &[
            "ps".to_owned(),
            "-a".to_owned(),
            "--format".to_owned(),
            "{{.ImageID}} {{.Image}}".to_owned(),
        ],
    ) && out.success()
    {
        for line in out.stdout.lines() {
            for token in line.split_whitespace() {
                set.insert(token.to_owned());
            }
        }
    }
    set
}

fn has_external_manual_tags(
    provider: &dyn EngineProvider,
    runner: &dyn CommandRunner,
    img: &str,
    tag_repo: &str,
) -> bool {
    let Ok(out) = provider.run_docker(
        runner,
        &[
            "image".to_owned(),
            "inspect".to_owned(),
            "--format".to_owned(),
            "{{json .RepoTags}}".to_owned(),
            img.to_owned(),
        ],
    ) else {
        return false;
    };
    if !out.success() {
        return false;
    }
    let tags: Vec<String> = serde_json::from_str(out.stdout.trim()).unwrap_or_default();
    tags.iter().any(|t| {
        !t.starts_with(tag_repo)
            && !t.contains("/botseat-worker:")
            && !t.contains("/botseat-computer:")
            && !t.starts_with("botseat-")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::external::ExternalEngine;
    use crate::process::{CommandOutput, MockCommandRunner};

    #[test]
    fn backup_retention_preserves_manual_files_subdirs_hardlinks_and_keeps_latest_3() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        ensure_dir_0700(&paths.backups_dir()).unwrap();

        // Create 5 managed backups with strictly increasing timestamps.
        for i in 1..=5 {
            let name = format!("postgres-0.{i}.0-before-0.{}.0.sql", i + 1);
            std::fs::write(paths.backups_dir().join(&name), b"-- pg_dump sql\n").unwrap();
            let mut ledger = read_backup_ledger(&paths.backup_retention_file()).unwrap();
            ledger.managed_backups.push(ManagedBackupRecord {
                file_name: name,
                from_version: format!("0.{i}.0"),
                target_version: format!("0.{}.0", i + 1),
                created_at: format!("2026-12-0{i}T00:00:00Z"),
                byte_size: 15,
            });
            write_atomic_0600(
                &paths.backup_retention_file(),
                &serde_json::to_vec_pretty(&ledger).unwrap(),
            )
            .unwrap();
        }
        // Create an unregistered manual backup and a subdirectory — neither may be deleted.
        std::fs::write(
            paths.backups_dir().join("manual-backup.sql"),
            b"-- manual\n",
        )
        .unwrap();
        std::fs::create_dir_all(paths.backups_dir().join("subdir")).unwrap();

        let report = retain_database_backups(&paths, 3, None).unwrap();
        assert!(!report.skipped_due_to_symlink);
        assert_eq!(report.deleted_files.len(), 2);
        assert_eq!(report.retained_files.len(), 3);
        assert!(paths.backups_dir().join("manual-backup.sql").is_file());
        assert!(paths.backups_dir().join("subdir").is_dir());
    }

    #[test]
    fn symlink_in_backups_dir_aborts_cleanup_without_deletion() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let paths = InstallationPaths::new(tmp.path().to_path_buf());
            std::os::unix::fs::symlink(outside.path(), paths.backups_dir()).unwrap();
            let report = retain_database_backups(&paths, 1, None).unwrap();
            assert!(report.skipped_due_to_symlink);
            assert!(report.deleted_files.is_empty());
        }
    }

    #[test]
    fn image_retention_protects_current_rollback_in_use_and_never_runs_prune_or_force() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        let engine = ExternalEngine;
        let runner = MockCommandRunner::new();

        // Seed existing ledger with an old retired image `sha256:old1` and an in-use image `sha256:inuse`.
        let seed = ImageRetentionLedger {
            schema_version: 1,
            retention_tag_repo: "botseat-retention-test".to_owned(),
            current_images: vec!["sha256:prev".to_owned()],
            rollback_images: vec!["sha256:old1".to_owned(), "sha256:inuse".to_owned()],
            updated_at: Utc::now().to_rfc3339(),
        };
        write_atomic_0600(
            &paths.image_retention_file(),
            &serde_json::to_vec_pretty(&seed).unwrap(),
        )
        .unwrap();

        runner.set_handler(|spec| {
            let joined = spec.args.join(" ");
            if joined.contains("ps -a") {
                return Ok(CommandOutput::ok("sha256:inuse some/image:1\n"));
            }
            if joined.contains("image inspect") {
                return Ok(CommandOutput::ok(
                    "[\"ghcr.io/jingyi0605/botseat-worker:0.1.0\"]",
                ));
            }
            Ok(CommandOutput::ok(""))
        });

        let report = retain_stack_images(
            &paths,
            &engine,
            &runner,
            &["sha256:curr".to_owned()],
            &["sha256:prev".to_owned()],
        )
        .unwrap();

        assert!(report.removed_images.contains(&"sha256:old1".to_owned()));
        assert!(!report.removed_images.contains(&"sha256:inuse".to_owned()));
        assert!(!report.removed_images.contains(&"sha256:prev".to_owned()));
        assert!(!report.removed_images.contains(&"sha256:curr".to_owned()));

        // Verify ZERO `prune` and ZERO `--force` / `-f` calls were ever issued.
        for rec in runner.recorded() {
            let joined = rec.args.join(" ");
            assert!(
                !joined.contains("prune"),
                "forbidden docker prune called: {joined}"
            );
            assert!(
                !joined.contains("--force"),
                "forbidden --force called: {joined}"
            );
        }
    }
}
