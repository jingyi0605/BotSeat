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
use crate::migrate_source::local::discover_local_instances;
use crate::migrate_source::pull::{TargetMigrationDestinations, pull_and_import_outcomego};
use crate::migrate_source::ssh::discover_remote_instances;
use crate::migrate_source::{MigrationSourceRequest, SshConnectionSpec};
use crate::process::CommandRunner;
use crate::redaction::SensitiveRedactor;
use crate::update::durable::emit_stdout_line_flushed;

pub async fn run(ctx: &CommandContext, cmd: &MigrateCommand) -> CliResult<String> {
    match &cmd.action {
        MigrateSubcommand::Push => push(ctx).await,
        MigrateSubcommand::Discover {
            source_dir,
            ssh_stdin,
        } => {
            let resp = if *ssh_stdin {
                let raw = ctx.read_stdin_bounded(16 * 1024, Duration::from_secs(5))?;
                let spec: SshConnectionSpec = serde_json::from_slice(&raw).map_err(|e| {
                    CliError::invalid_input(format!("Invalid SSH discover JSON on stdin: {e}"))
                })?;
                let mut redactor = SensitiveRedactor::new();
                redactor.register_env_map(&ctx.env);
                spec.register_secrets(&mut redactor);
                spec.validate()?;
                let spec_c = spec.clone();
                let res = tokio::task::spawn_blocking(move || discover_remote_instances(&spec_c))
                    .await
                    .map_err(|e| CliError::unknown(format!("SSH discover task panicked: {e}")))?;
                res.map_err(|mut err| {
                    err.message = redactor.redact(&err.message);
                    err
                })?
            } else {
                let dir_c = source_dir.clone();
                let env_c = ctx.env.clone();
                tokio::task::spawn_blocking(move || {
                    discover_local_instances(dir_c.as_deref(), &env_c)
                })
                .await
                .map_err(|e| CliError::unknown(format!("Local discover task panicked: {e}")))??
            };
            Ok(serde_json::to_string_pretty(&resp)?)
        }
        MigrateSubcommand::Pull {
            database_url,
            asset_root,
            workspace_root,
            agent_data_root,
            json_progress,
        } => {
            let raw = ctx.read_stdin_bounded(16 * 1024, Duration::from_secs(5))?;
            let req: MigrationSourceRequest = serde_json::from_slice(&raw).map_err(|e| {
                CliError::invalid_input(format!("Invalid migrate pull JSON on stdin: {e}"))
            })?;
            req.validate()?;

            let mut file_env = read_env_file(&ctx.paths.env_file()).unwrap_or_default();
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

            let target_asset_root = asset_root
                .clone()
                .unwrap_or_else(|| ctx.paths.native_assets_dir());
            let target_workspace_root = workspace_root
                .clone()
                .or_else(|| Some(ctx.paths.native_os_sandbox_root()));
            let target_agent_data_root = agent_data_root
                .clone()
                .or_else(|| Some(ctx.paths.native_data_dir().join("agent-data")));

            let mut redactor = SensitiveRedactor::new();
            redactor.register_env_map(&ctx.env);
            redactor.register_env_map(&file_env);
            req.register_secrets(&mut redactor);

            let mut progress_lines = Vec::new();
            let stream_stdout = ctx.stream_stdout && *json_progress;
            let emit_progress = *json_progress;
            let pull_res = pull_and_import_outcomego(
                &req,
                &ctx.env,
                &TargetMigrationDestinations {
                    target_database_url: db_url,
                    target_auth_secret,
                    target_asset_root,
                    target_workspace_root,
                    target_agent_data_root,
                },
                &mut redactor,
                |stage, status, msg| {
                    if emit_progress {
                        let line = serde_json::json!({
                            "schemaVersion": 1,
                            "ts": chrono::Utc::now().to_rfc3339(),
                            "type": "stage",
                            "stage": stage,
                            "status": status,
                            "message": msg,
                        })
                        .to_string();
                        if stream_stdout {
                            emit_stdout_line_flushed(&line);
                        }
                        progress_lines.push(line);
                    }
                },
                |_| Ok(None),
            )
            .await;
            let summary = pull_res.map_err(|mut err| {
                err.message = redactor.redact(&err.message);
                err
            })?;

            if ctx.paths.env_file().is_file() {
                file_env.insert("BOTSEAT_LEGACY_MIGRATED".to_owned(), "1".to_owned());
                let _ = write_env_file(&ctx.paths.env_file(), &file_env);
            }

            if *json_progress {
                let res_line = serde_json::json!({
                    "schemaVersion": 1,
                    "ts": chrono::Utc::now().to_rfc3339(),
                    "type": "result",
                    "result": summary,
                })
                .to_string();
                if stream_stdout {
                    emit_stdout_line_flushed(&res_line);
                    Ok(String::new())
                } else {
                    progress_lines.push(res_line);
                    Ok(progress_lines.join("\n"))
                }
            } else {
                Ok(serde_json::to_string_pretty(&summary)?)
            }
        }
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

            let control_token = ctx
                .env
                .get("BOTSEAT_CONTROL_TOKEN")
                .or_else(|| file_env.get("BOTSEAT_CONTROL_TOKEN"))
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.trim().as_bytes().to_vec());
            let opts = ExportOptions {
                auth_secret,
                control_token,
                asset_root: asset_root.clone(),
                agent_data_root: None,
                pi_agent_dir: None,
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
                .unwrap_or_else(|| ctx.paths.native_assets_dir());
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
pub(crate) struct EmbeddedPgBridgeGuard {
    container_name: String,
    pub(crate) database_url: String,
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

pub(crate) async fn start_embedded_pg_maintenance_bridge(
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

    let guard = EmbeddedPgBridgeGuard {
        container_name: container_name.clone(),
        database_url: format!("postgres://botseat@127.0.0.1:{free_port}/botseat"),
        provider: provider.clone(),
        runner: ctx.runner.clone(),
    };

    // Wait up to 30s for embedded PG17 (including first-time `initdb`) to accept connections.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let ready = provider
            .run_docker(
                ctx.runner.as_ref(),
                &[
                    "exec".to_owned(),
                    container_name.clone(),
                    "pg_isready".to_owned(),
                    "-U".to_owned(),
                    "botseat".to_owned(),
                    "-d".to_owned(),
                    "botseat".to_owned(),
                ],
            )
            .is_ok_and(|o| o.success());
        if ready {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(CliError::unknown(
                "Timed out waiting for temporary embedded PG17 maintenance bridge to become ready.",
            ));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    Ok(guard)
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

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushRequest {
    target_url: String,
    setup_code: Option<String>,
    /// Ticket already issued to the signed-in owner (replace import from Settings).
    upload_ticket: Option<String>,
    migration: MigrationSourceRequest,
}

/// Plain HTTP is acceptable for loopback and private-network (LAN, link-local, CGNAT) servers.
fn is_private_host(host: url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(d) => d == "localhost",
        url::Host::Ipv4(ip) => {
            let [a, b, ..] = ip.octets();
            ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || (a == 100 && (64..128).contains(&b))
        }
        url::Host::Ipv6(ip) => {
            let first = ip.segments()[0];
            ip.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

fn setup_url(raw: &str) -> CliResult<String> {
    let invalid =
        || CliError::invalid_input("Use HTTPS, or HTTP on a loopback or LAN server, for migration");
    let url = url::Url::parse(raw).map_err(|_| invalid())?;
    let local = url.host().is_some_and(is_private_host);
    if !(url.scheme() == "https" || (local && url.scheme() == "http"))
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(format!(
        "{}/api/auth/setup",
        url.as_str().trim_end_matches('/')
    ))
}

async fn setup_response(res: reqwest::Result<reqwest::Response>) -> CliResult<serde_json::Value> {
    let response = res.map_err(|_| CliError::unknown("Could not reach the destination server"))?;
    let status = response.status();
    let data = response
        .json::<serde_json::Value>()
        .await
        .unwrap_or_default();
    if !status.is_success() {
        let msg = match data["error"]["code"].as_str() {
            Some("workspace_read_only") => {
                "workspace_read_only: Make the destination workspace writable or clear Copy workspace files"
            }
            Some("migration_storage") => {
                "migration_storage: Check destination permissions and file conflicts"
            }
            Some("server_busy") => "server_busy: Stop running bots on the destination and retry",
            Some("owner_already_exists") => {
                "owner_already_exists: The destination was already initialized"
            }
            Some("invalid_setup_code" | "local_setup_required") => {
                "invalid_setup_code: Request a new code on the destination server"
            }
            _ => {
                "Destination rejected migration. Check server compatibility and the selected source"
            }
        };
        return Err(CliError::invalid_input(msg));
    }
    Ok(data)
}

async fn push(ctx: &CommandContext) -> CliResult<String> {
    let raw = ctx.read_stdin_bounded(32 * 1024, Duration::from_secs(5))?;
    let input: PushRequest = serde_json::from_slice(&raw)
        .map_err(|_| CliError::invalid_input("Invalid migration request"))?;
    let endpoint = setup_url(&input.target_url)?;
    let req = &input.migration;
    req.validate()?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(1800))
        .build()
        .map_err(|_| CliError::unknown("Unable to build migration client"))?;
    // Authenticate before taking the source offline. Never send SSH material to the destination.
    let grant = match &input.upload_ticket {
        Some(ticket) => serde_json::json!({ "ticket": ticket }),
        None => setup_response(client.post(format!("{endpoint}/prepare"))
            .json(&serde_json::json!({"setupCode":input.setup_code,"copyWorkspace":req.copy_workspace}))
            .send().await).await?,
    };
    let ticket = grant["ticket"]
        .as_str()
        .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| CliError::invalid_input("Destination does not support migration"))?;
    let mut lines = Vec::new();
    let mut emit = |stage: &str, status: &str, msg: &str| {
        let line = serde_json::json!({"schemaVersion":1,"type":"stage","stage":stage,"status":status,"message":msg}).to_string();
        if ctx.stream_stdout {
            emit_stdout_line_flushed(&line);
        } else {
            lines.push(line);
        }
    };
    let mut redactor = SensitiveRedactor::new();
    redactor.register_secret(ticket);
    let staging = tempfile::tempdir()?;
    let (_, warnings) = crate::migrate_source::pull::export_source(
        req,
        &ctx.env,
        &staging,
        Some(ticket.as_bytes()),
        &mut redactor,
        &mut emit,
    )
    .await
    .map_err(|mut e| {
        e.message = redactor.redact(&e.message);
        e
    })?;
    let mut file = tempfile::tempfile()?;
    {
        let mut tar = tar::Builder::new(&mut file);
        tar.follow_symlinks(false);
        tar.append_dir_all("archive", staging.path().join("portable-archive"))?;
        for (enabled, src, dest) in [
            (req.copy_workspace, "src-workspace", "workspace"),
            (req.copy_agent_data, "src-agent-data", "agent-data"),
        ] {
            let path = staging.path().join(src);
            if enabled && path.is_dir() {
                tar.append_dir_all(dest, path)?;
            }
        }
        tar.finish()?;
    }
    use std::io::Seek;
    file.rewind()?;
    if ctx
        .env
        .get("BOTSEAT_BOOTSTRAP_CANCEL_FILE")
        .is_some_and(|p| Path::new(p).exists())
    {
        return Err(CliError::invalid_input("Migration cancelled"));
    }
    emit(
        "import_db",
        "started",
        "Uploading to the selected BotSeat server",
    );
    let mut result = setup_response(
        client
            .post(format!("{endpoint}/import"))
            .bearer_auth(ticket)
            .header(reqwest::header::CONTENT_LENGTH, file.metadata()?.len())
            .body(tokio::fs::File::from_std(file))
            .send()
            .await,
    )
    .await?;
    if !result["username"].is_string() || !result["migrationSummary"].is_object() {
        return Err(CliError::unknown(
            "Check the destination before retrying migration",
        ));
    }
    result["url"] = input.target_url.into();
    result["migrationSummary"]["warnings"] = warnings.into();
    emit(
        "restore_files",
        "completed",
        "Restored data on the selected BotSeat server",
    );
    lines.push(serde_json::json!({"schemaVersion":1,"type":"result","result":result}).to_string());
    Ok(lines.join("\n"))
}

#[test]
fn migration_destination_preserves_base_path_and_rejects_insecure_remote_targets() {
    assert_eq!(
        setup_url("https://example.org/seat/").unwrap(),
        "https://example.org/seat/api/auth/setup"
    );
    for url in [
        "http://127.0.0.1:8787",
        "http://localhost:8787",
        "http://10.255.0.45:18787",
        "http://192.168.1.20",
        "http://172.16.0.2",
        "http://100.101.1.2",
        "http://[fd00::1]:8787",
    ] {
        assert!(setup_url(url).is_ok(), "{url}");
    }
    for url in [
        "http://remote.example",
        "http://8.8.8.8",
        "https://user:pwd@host",
        "http://localhost.example",
        "https://host?secret",
    ] {
        assert!(setup_url(url).is_err());
    }
}
