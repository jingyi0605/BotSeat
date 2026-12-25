//! `botseat migrate export` and `botseat migrate import` (`FP-016` / Spec 003 Requirement 10.4):
//!
//! Uses `botseat-db::PortableArchive` (`Portable Archive v1`) directly for BOTH:
//! - Direct PostgreSQL 17 connections (`--database-url` or `DATABASE_URL`)
//! - Container-embedded PG17 stacks (via Spec 004 `botseat-worker-init --pg-only-maintenance`
//!   exposing a temporary loopback PostgreSQL socket on `127.0.0.1:<ephemeral_port>` with automatic cleanup).
//!
//! Never invokes any nonexistent container `botseat-daemon archive` subcommand!

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use botseat_db::{ExportOptions, ImportOptions, PgPoolFactory, PortableArchive};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use sqlx::PgPool;
use uuid::Uuid;

use crate::args::{MigrateCommand, MigrateSubcommand};
use crate::commands::CommandContext;
use crate::compose::ComposeProject;
use crate::config::env::{read_env_file, write_env_file};
use crate::config::manifest::InstallationManifest;
use crate::engine::{EngineProvider, provider_for_kind};
use crate::errors::{CliError, CliResult};
use crate::process::CommandRunner;

pub async fn run(ctx: &CommandContext, cmd: &MigrateCommand) -> CliResult<String> {
    match &cmd.action {
        MigrateSubcommand::Export {
            output,
            database_url,
            source_kind,
            asset_root,
            workspace_root,
        } => {
            let file_env = read_env_file(&ctx.paths.env_file()).unwrap_or_default();
            let auth_secret = resolve_auth_secret(&ctx.env, &file_env)?;
            let explicit_url = database_url
                .clone()
                .or_else(|| ctx.env.get("DATABASE_URL").cloned())
                .or_else(|| file_env.get("DATABASE_URL").cloned())
                .filter(|s| !s.trim().is_empty());

            let (db_url, _pg_guard) = match explicit_url {
                Some(u) => (u, None),
                None => {
                    let guard = start_embedded_pg_maintenance_bridge(ctx).await?;
                    let u = guard.database_url.clone();
                    (u, Some(guard))
                }
            };

            let pool = PgPoolFactory::connect(&db_url, 8).await.map_err(|e| {
                CliError::unknown(format!("Failed to connect to PostgreSQL 17: {e}"))
            })?;

            let is_legacy = match source_kind.as_str() {
                "v1" => true,
                "v2" => false,
                "auto" => detect_legacy_v1_schema(&pool).await,
                other => {
                    return Err(CliError::invalid_input(format!(
                        "Invalid --source-kind `{other}` (expected auto|v1|v2)"
                    )));
                }
            };

            let opts = ExportOptions {
                auth_secret,
                asset_root: asset_root.clone(),
                workspace_root: workspace_root.clone(),
                companion_volumes: Vec::new(),
            };

            let is_tar_gz = is_tar_gz_path(output);
            let staging_temp = if is_tar_gz {
                Some(tempfile::tempdir()?)
            } else {
                None
            };
            let target_dir: &Path = match &staging_temp {
                Some(t) => t.path(),
                None => output.as_path(),
            };

            let summary = if is_legacy {
                PortableArchive::export_from_legacy_v1(&pool, target_dir, &opts).await
            } else {
                PortableArchive::export_from_v2(&pool, target_dir, &opts).await
            }
            .map_err(|e| CliError::unknown(format!("Portable Archive export failed: {e}")))?;

            if is_tar_gz {
                pack_dir_to_tar_gz(target_dir, output)?;
            }

            let payload = serde_json::json!({
                "schemaVersion": summary.manifest.schema_version,
                "sourceKind": summary.manifest.source_kind.as_str(),
                "tablesExported": summary.manifest.jsonl_files.len(),
                "totalRecords": summary.total_records,
                "assetsExported": summary.manifest.assets.len(),
                "output": output.display().to_string(),
            });
            Ok(serde_json::to_string_pretty(&payload)?)
        }
        MigrateSubcommand::Import {
            archive,
            source_secret_stdin,
            database_url,
            asset_root,
        } => {
            let mut file_env = read_env_file(&ctx.paths.env_file()).unwrap_or_default();
            let source_secret = if *source_secret_stdin {
                let raw = ctx.read_stdin_bounded(4096, Duration::from_secs(5))?;
                let trimmed = String::from_utf8_lossy(&raw).trim().to_owned();
                if trimmed.is_empty() {
                    return Err(CliError::invalid_input(
                        "`--source-secret-stdin` was set, but stdin was empty.",
                    ));
                }
                Some(trimmed.into_bytes())
            } else {
                None
            };

            let target_auth_secret = resolve_auth_secret(&ctx.env, &file_env)?;
            let explicit_url = database_url
                .clone()
                .or_else(|| ctx.env.get("DATABASE_URL").cloned())
                .or_else(|| file_env.get("DATABASE_URL").cloned())
                .filter(|s| !s.trim().is_empty());

            let (db_url, _pg_guard) = match explicit_url {
                Some(u) => (u, None),
                None => {
                    let guard = start_embedded_pg_maintenance_bridge(ctx).await?;
                    let u = guard.database_url.clone();
                    (u, Some(guard))
                }
            };

            let pool = PgPoolFactory::connect(&db_url, 8).await.map_err(|e| {
                CliError::unknown(format!("Failed to connect to PostgreSQL 17: {e}"))
            })?;

            let _ = botseat_db::run_migrations(&pool)
                .await
                .map_err(|e| CliError::unknown(format!("Target DB migrations failed: {e}")))?;

            let unpacked_temp = if archive.is_file() && is_tar_gz_path(archive) {
                let td = tempfile::tempdir()?;
                unpack_tar_gz_to_dir(archive, td.path())?;
                Some(td)
            } else {
                None
            };
            let archive_dir: &Path = match &unpacked_temp {
                Some(t) => t.path(),
                None => archive.as_path(),
            };

            let target_assets = asset_root
                .clone()
                .unwrap_or_else(|| ctx.paths.root.join("imported-assets"));
            let opts = ImportOptions {
                target_auth_secret,
                source_auth_secret: source_secret,
                asset_root: target_assets,
            };
            let summary = PortableArchive::import_into(&pool, archive_dir, &opts)
                .await
                .map_err(|e| CliError::unknown(format!("Portable Archive import failed: {e}")))?;

            if ctx.paths.env_file().is_file() {
                file_env.insert("BOTSEAT_LEGACY_MIGRATED".to_owned(), "1".to_owned());
                let _ = write_env_file(&ctx.paths.env_file(), &file_env);
            }

            let payload = serde_json::json!({
                "tablesImported": summary.tables_imported,
                "totalRecords": summary.total_records,
                "assetsImported": summary.assets_imported,
                "reencryptedFields": summary.reencrypted_fields,
                "maxEventSequence": summary.max_event_sequence,
            });
            Ok(serde_json::to_string_pretty(&payload)?)
        }
    }
}

/// RAII handle for a temporary Spec 004 `botseat-worker-init --pg-only-maintenance` container
/// exposing embedded PG17 exclusively on `127.0.0.1:<ephemeral_port>` during CLI migration.
struct EmbeddedPgBridgeGuard {
    container_name: String,
    database_url: String,
    provider: std::sync::Arc<dyn EngineProvider>,
    runner: std::sync::Arc<dyn CommandRunner>,
}

impl Drop for EmbeddedPgBridgeGuard {
    fn drop(&mut self) {
        let _ = self.provider.run_docker(
            self.runner.as_ref(),
            &[
                "rm".to_owned(),
                "-f".to_owned(),
                self.container_name.clone(),
            ],
        );
    }
}

async fn start_embedded_pg_maintenance_bridge(
    ctx: &CommandContext,
) -> CliResult<EmbeddedPgBridgeGuard> {
    let manifest = InstallationManifest::read(&ctx.paths.manifest_file())?;
    let provider = provider_for_kind(manifest.engine.kind, &ctx.paths);
    let project = ComposeProject::from_installation(&ctx.paths, &manifest);

    // Stop live stack cleanly before mounting embedded PG17 data volume in PG-only maintenance mode.
    let _ = project.stop(provider.as_ref(), ctx.runner.as_ref(), 60);

    let free_port = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| CliError::unknown(format!("Failed to allocate loopback port: {e}")))?
        .local_addr()?
        .port();
    let container_name = format!("botseat-migrate-pg-{}", &Uuid::new_v4().to_string()[..8]);

    let out = project.run_with_timeout(
        provider.as_ref(),
        ctx.runner.as_ref(),
        &[
            "run".to_owned(),
            "-d".to_owned(),
            "--rm".to_owned(),
            "--no-deps".to_owned(),
            "--name".to_owned(),
            container_name.clone(),
            "-p".to_owned(),
            format!("127.0.0.1:{free_port}:5432"),
            "--entrypoint".to_owned(),
            "botseat-worker-init".to_owned(),
            "worker".to_owned(),
            "--pg-only-maintenance".to_owned(),
            "--".to_owned(),
            "sleep".to_owned(),
            "3600".to_owned(),
        ],
        Some(Duration::from_secs(60)),
    )?;
    if !out.success() {
        return Err(CliError::unknown(format!(
            "Failed to start temporary PG-only maintenance bridge: {}",
            out.stderr.trim()
        )));
    }

    Ok(EmbeddedPgBridgeGuard {
        container_name,
        database_url: format!("postgres://botseat@127.0.0.1:{free_port}/botseat"),
        provider,
        runner: ctx.runner.clone(),
    })
}

fn resolve_auth_secret(
    proc_env: &std::collections::BTreeMap<String, String>,
    file_env: &std::collections::BTreeMap<String, String>,
) -> CliResult<Vec<u8>> {
    proc_env
        .get("BOTSEAT_AUTH_SECRET")
        .or_else(|| file_env.get("BOTSEAT_AUTH_SECRET"))
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().as_bytes().to_vec())
        .ok_or_else(|| {
            CliError::invalid_input(
                "BOTSEAT_AUTH_SECRET is required for Portable Archive export/import.",
            )
        })
}

async fn detect_legacy_v1_schema(pool: &PgPool) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = '_prisma_migrations')",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(false)
}

fn is_tar_gz_path(p: &Path) -> bool {
    let s = p.to_string_lossy().to_ascii_lowercase();
    s.ends_with(".tar.gz") || s.ends_with(".tgz")
}

fn pack_dir_to_tar_gz(src_dir: &Path, dst_file: &Path) -> CliResult<()> {
    if let Some(parent) = dst_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::File::create(dst_file)?;
    let enc = GzEncoder::new(file, Compression::default());
    let mut tar = tar::Builder::new(enc);
    tar.append_dir_all(".", src_dir)?;
    let enc = tar.into_inner()?;
    enc.finish()?;
    Ok(())
}

fn unpack_tar_gz_to_dir(src_file: &Path, dst_dir: &Path) -> CliResult<()> {
    let file = std::fs::File::open(src_file)?;
    let dec = GzDecoder::new(file);
    let mut archive = tar::Archive::new(dec);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path: PathBuf = entry.path()?.into_owned();
        if path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(CliError::invalid_input(
                "Archive contains unsafe relative path",
            ));
        }
        entry.unpack_in(dst_dir)?;
    }
    Ok(())
}
