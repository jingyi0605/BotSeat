//! Unified OutcomeGo -> BotSeat online pull & atomic import orchestrator.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use botseat_db::{ExportOptions, ImportOptions, PgPoolFactory, PortableArchive};
use sqlx::Row;

use crate::errors::{CliError, CliResult};
use crate::migrate_source::local::{
    LocalPgBridgeGuard, discover_local_instances, open_local_pg_bridge, probe_local_volume_sizes,
    pull_local_volume_to_dir_with_progress, stop_local_outcomego_app_services,
};
use crate::migrate_source::ssh::{
    SshPgTunnelGuard, discover_remote_instances, open_remote_pg_tunnel, probe_remote_volume_sizes,
    pull_remote_volume_to_dir_with_progress, run_ssh_text,
};
use crate::migrate_source::{
    DiscoveredOutcomeGoInstance, MigrationPullSummary, MigrationSourceRequest, SourceTransportKind,
    format_bytes_human, parse_database_url_credentials, parse_env_text, resolve_legacy_volume_name,
    shell_quote,
};
use crate::redaction::SensitiveRedactor;

pub struct TargetMigrationDestinations {
    pub target_database_url: String,
    pub target_auth_secret: Vec<u8>,
    pub target_asset_root: PathBuf,
    pub target_workspace_root: Option<PathBuf>,
    pub target_agent_data_root: Option<PathBuf>,
}

enum ActivePgBridge {
    Local(LocalPgBridgeGuard),
    Remote(SshPgTunnelGuard),
}

impl ActivePgBridge {
    fn local_port(&self) -> u16 {
        match self {
            Self::Local(g) => g.local_port,
            Self::Remote(g) => g.local_port,
        }
    }
}

/// Resolve the selected OutcomeGo instance, pull DB + secrets + assets + model configs + workspace
/// & agent-data over either local Docker or SSH tunnel, and atomically import into BotSeat PG17.
pub async fn pull_and_import_outcomego<'a, F>(
    req: &MigrationSourceRequest,
    process_env: &BTreeMap<String, String>,
    target: &TargetMigrationDestinations,
    redactor: &mut SensitiveRedactor,
    mut on_stage: F,
    publish: impl FnOnce(&str) -> CliResult<Option<super::local::DockerRestore<'a>>>,
) -> CliResult<MigrationPullSummary>
where
    F: FnMut(&str, &str, Option<f64>, &str),
{
    let dst_pool = PgPoolFactory::connect(&target.target_database_url, 8)
        .await
        .map_err(|e| CliError::unknown(format!("Failed to connect to target BotSeat PG17: {e}")))?;
    let _ = botseat_db::run_migrations(&dst_pool)
        .await
        .map_err(|e| CliError::unknown(format!("Target BotSeat DB migrations failed: {e}")))?;

    let db_error = |e: sqlx::Error| CliError::unknown(format!("Target database failure: {e}"));
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM users)")
        .fetch_one(&dst_pool)
        .await
        .map_err(db_error)?
    {
        return Err(CliError::invalid_input(
            "The destination was already initialized",
        ));
    }
    let staging = tempfile::tempdir()?;
    let (source_auth_secret, warnings) =
        export_source(req, process_env, &staging, None, redactor, &mut on_stage).await?;
    let stage_archive = staging.path().join("portable-archive");
    let stage_workspace = staging.path().join("src-workspace");
    let stage_agent_data = staging.path().join("src-agent-data");
    // 7. Atomically import into target BotSeat PG17 with key rotation & canonical asset layout.
    on_stage(
        "import_db",
        "started",
        Some(0.0),
        "Importing Portable Archive into BotSeat PG17 with key re-encryption",
    );
    let mut tx = dst_pool.begin().await.map_err(db_error)?;
    sqlx::query("LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM users)")
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?
    {
        return Err(CliError::invalid_input(
            "The destination was already initialized",
        ));
    }
    let import_opts = ImportOptions {
        target_auth_secret: target.target_auth_secret.clone(),
        source_auth_secret: Some(source_auth_secret),
        asset_root: staging.path().join("validated-assets"),
    };
    let imported = PortableArchive::import_in_transaction_with_progress(
        &mut tx,
        &stage_archive,
        &import_opts,
        |pct, _phase, msg| {
            on_stage("import_db", "running", Some(pct), &msg);
        },
    )
    .await
    .map_err(|e| CliError::unknown(format!("BotSeat PG17 import failed: {e}")))?;

    // Inspect migrated owner username, providers count, and device-link plugins requiring re-auth.
    let owner_username: Option<String> = sqlx::query_scalar(
        "SELECT username FROM public.users WHERE is_shadow = false AND account_source = 'local' AND password_hash IS NOT NULL ORDER BY created_at ASC LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?.flatten();
    let owner = owner_username
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| CliError::invalid_input("No sign-in account found in OutcomeGo"))?;

    let providers_imported: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM public.inference_providers")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;

    let reauth_rows = sqlx::query(
        "SELECT plugin_key, account_label FROM public.plugin_connections WHERE status = 'needs_auth' ORDER BY plugin_key ASC",
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut reauth_notice = Vec::new();
    for row in reauth_rows {
        let pkey: String = row.try_get("plugin_key").unwrap_or_default();
        let label: String = row.try_get("account_label").unwrap_or_default();
        reauth_notice.push(format!("{pkey} ({label})"));
    }

    on_stage(
        "import_db",
        "completed",
        Some(100.0),
        &format!(
            "Imported {} records ({} tables, {} providers, {} assets)",
            imported.total_records,
            imported.tables_imported,
            providers_imported,
            imported.assets_imported
        ),
    );

    // 8. Restore workspace & agent-data files to target directories.
    on_stage(
        "restore_files",
        "started",
        Some(10.0),
        "Restoring workspace and agent-data files into BotSeat",
    );
    let mut files = botseat_db::archive::restore::RestoredFiles::default();
    files.restore(&import_opts.asset_root, &target.target_asset_root)?;
    on_stage(
        "restore_files",
        "running",
        Some(40.0),
        "Restored assets; copying workspace files",
    );
    let mut workspace_files_copied = 0u64;
    if req.copy_workspace
        && stage_workspace.is_dir()
        && let Some(dst_ws) = target.target_workspace_root.as_deref()
    {
        workspace_files_copied = files.restore(&stage_workspace, dst_ws)?;
    }
    on_stage(
        "restore_files",
        "running",
        Some(75.0),
        "Copying bot data files and committing transaction",
    );

    let mut agent_data_files_copied = 0u64;
    if req.copy_agent_data
        && stage_agent_data.is_dir()
        && let Some(dst_ad) = target.target_agent_data_root.as_deref()
    {
        agent_data_files_copied = files.restore(&stage_agent_data, dst_ad)?;
    }

    let docker = publish(owner)?;
    tx.commit().await.map_err(db_error)?;
    files.commit();
    if let Some(guard) = docker {
        guard.commit();
    }
    on_stage(
        "restore_files",
        "completed",
        Some(100.0),
        &format!(
            "Restored {} workspace files and {} agent-data files",
            workspace_files_copied, agent_data_files_copied
        ),
    );

    Ok(MigrationPullSummary {
        tables_imported: imported.tables_imported,
        total_records: imported.total_records,
        assets_imported: imported.assets_imported,
        reencrypted_fields: imported.reencrypted_fields,
        providers_imported: providers_imported.max(0) as usize,
        workspace_files_copied,
        agent_data_files_copied,
        owner_username,
        warnings,
        reauth_notice,
    })
}

pub(crate) async fn export_source(
    req: &MigrationSourceRequest,
    process_env: &BTreeMap<String, String>,
    staging: &tempfile::TempDir,
    transfer_key: Option<&[u8]>,
    redactor: &mut SensitiveRedactor,
    on_stage: &mut impl FnMut(&str, &str, Option<f64>, &str),
) -> CliResult<(Vec<u8>, Vec<String>)> {
    req.validate()?;
    req.register_secrets(redactor);

    on_stage(
        "source_prepare",
        "started",
        Some(10.0),
        "Inspecting selected OutcomeGo instance and reading configuration",
    );

    // 1. Discover & match selected instance.
    let discovered = match req.source_kind {
        SourceTransportKind::Local => {
            discover_local_instances(req.install_dir.as_deref().map(Path::new), process_env)?
        }
        SourceTransportKind::Ssh => {
            let ssh = req.ssh.as_ref().expect("validated");
            discover_remote_instances(ssh)?
        }
    };

    let instance = select_matching_instance(&discovered.instances, req)?;
    let pg_volume = resolve_legacy_volume_name(
        &instance.volumes,
        &instance.compose_project,
        "postgres",
    )
    .ok_or_else(|| {
        CliError::invalid_input(format!(
            "Selected OutcomeGo instance `{}` does not have a legacy PostgreSQL volume (`outcomego_postgres` or `botseat_postgres`).",
            instance.compose_project
        ))
    })?;

    on_stage(
        "source_prepare",
        "running",
        Some(35.0),
        "Reading OutcomeGo configuration and secrets",
    );
    // 2. Read source `.env` (with Docker container env fallback, kept strictly in memory, never logged).
    let source_env = read_source_env(req, &instance)?;
    redactor.register_env_map(&source_env);

    let mut warnings = discovered.warnings;
    let source_auth_secret = match source_env
        .get("OUTCOMEGO_AUTH_SECRET")
        .or_else(|| source_env.get("BOTSEAT_AUTH_SECRET"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        Some(s) => s.as_bytes().to_vec(),
        None => {
            warnings.push(
                "Source OutcomeGo `.env` did not contain `OUTCOMEGO_AUTH_SECRET` / `BOTSEAT_AUTH_SECRET`; fell back to local compose default secret (saved voice/transcription API keys may need to be re-entered if a custom secret was used)."
                    .to_owned(),
            );
            b"local-compose-auth-secret-change-me-now".to_vec()
        }
    };
    let source_control_token = source_env
        .get("OUTCOMEGO_CONTROL_TOKEN")
        .or_else(|| source_env.get("BOTSEAT_CONTROL_TOKEN"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.as_bytes().to_vec());
    let (url_user, url_pass, url_db) = source_env
        .get("DATABASE_URL")
        .map(|u| parse_database_url_credentials(u))
        .unwrap_or((None, None, None));
    let default_pg_ident = if pg_volume.contains("outcomego_postgres") {
        "outcomego"
    } else {
        "botseat"
    };
    let pg_user = source_env
        .get("POSTGRES_USER")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .or(url_user.as_deref())
        .unwrap_or(default_pg_ident);
    let pg_password = source_env
        .get("POSTGRES_PASSWORD")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .or(url_pass.as_deref())
        .unwrap_or("botseat-local-only");
    let pg_db = source_env
        .get("POSTGRES_DB")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .or(url_db.as_deref())
        .unwrap_or(default_pg_ident);

    // 3. Optionally stop source OutcomeGo app containers for write consistency (keeps source intact).
    if req.stop_source_services {
        on_stage(
            "source_prepare",
            "running",
            Some(55.0),
            "Pausing source OutcomeGo services for snapshot consistency",
        );
        let stopped = match req.source_kind {
            SourceTransportKind::Local => {
                stop_local_outcomego_app_services(&instance.compose_project)?.join(" ")
            }
            SourceTransportKind::Ssh => {
                let ssh = req.ssh.as_ref().expect("validated");
                let proj_q = shell_quote(&instance.compose_project);
                let stop_cmd = format!(
                    r#"sh -c 'PROJ="$1"; STOPPED=""
for svc in server worker computer voice-local; do
  ids=$(docker ps -q --filter "label=com.docker.compose.project=$PROJ" --filter "label=com.docker.compose.service=$svc") || {{ echo "Cannot list $svc. Already stopped: $STOPPED" >&2; exit 1; }}
  for cid in $ids; do
    docker stop -t 20 "$cid" >/dev/null || {{ echo "Cannot stop $svc. Already stopped: $STOPPED" >&2; exit 1; }}
    STOPPED="$STOPPED $svc"
  done
done
echo "$STOPPED"' _ {proj_q}"#
                );
                run_ssh_text(ssh, &stop_cmd)?.trim().to_owned()
            }
        };
        if !stopped.is_empty() {
            on_stage("source_stopped", "completed", None, &stopped);
            warnings.push(format!(
                "Stopped source services: {stopped}. Restart manually if needed."
            ));
        }
    }

    // 4. Open temporary PG17 bridge / SSH tunnel.
    on_stage(
        "source_prepare",
        "running",
        Some(80.0),
        "Opening PostgreSQL snapshot connection",
    );
    let mut pg_was_stopped = false;
    let mut stopped_pg = || {
        pg_was_stopped = true;
    };
    let on_stop = req
        .stop_source_services
        .then_some(&mut stopped_pg as &mut dyn FnMut());
    let pg_bridge = match req.source_kind {
        SourceTransportKind::Local => ActivePgBridge::Local(open_local_pg_bridge(
            &instance.compose_project,
            &pg_volume,
            pg_user,
            pg_password,
            pg_db,
            on_stop,
        )?),
        SourceTransportKind::Ssh => {
            let ssh = req.ssh.as_ref().expect("validated");
            ActivePgBridge::Remote(open_remote_pg_tunnel(
                ssh,
                &instance.compose_project,
                &pg_volume,
                pg_user,
                pg_password,
                pg_db,
                on_stop,
            )?)
        }
    };
    if pg_was_stopped {
        on_stage("source_stopped", "completed", None, "postgres");
        warnings.push("Stopped source services: postgres. Restart manually if needed.".to_owned());
    }

    on_stage(
        "source_prepare",
        "completed",
        Some(100.0),
        &format!(
            "Connected to OutcomeGo `{}` (project `{}`)",
            instance.label, instance.compose_project
        ),
    );

    // 5. Pull companion volumes needed for export & restore into a local temp staging area.
    on_stage(
        "pull_files",
        "started",
        Some(0.0),
        "Measuring source volume sizes and preparing transfer",
    );
    let stage_assets = staging.path().join("src-assets");
    let stage_agent_data = staging.path().join("src-agent-data");
    let stage_pi_agent = staging.path().join("src-pi-agent");
    let stage_workspace = staging.path().join("src-workspace");
    let stage_archive = staging.path().join("portable-archive");

    let assets_vol =
        resolve_legacy_volume_name(&instance.volumes, &instance.compose_project, "assets");
    let agent_data_vol =
        resolve_legacy_volume_name(&instance.volumes, &instance.compose_project, "agent_data");
    let comp_home_vol = resolve_legacy_volume_name(
        &instance.volumes,
        &instance.compose_project,
        "computer_home",
    );
    let workspace_vol =
        resolve_legacy_volume_name(&instance.volumes, &instance.compose_project, "workspace");

    struct PullTask<'a> {
        label: &'a str,
        volume: String,
        sub_path: Option<&'a str>,
        dst_dir: PathBuf,
        optional: bool,
    }
    let mut tasks: Vec<PullTask<'_>> = Vec::new();
    if let Some(vol) = assets_vol {
        tasks.push(PullTask {
            label: "assets",
            volume: vol,
            sub_path: None,
            dst_dir: stage_assets.clone(),
            optional: false,
        });
    }
    if let Some(vol) = agent_data_vol {
        tasks.push(PullTask {
            label: "bot data",
            volume: vol,
            sub_path: None,
            dst_dir: stage_agent_data.clone(),
            optional: false,
        });
    }
    if let Some(vol) = comp_home_vol {
        tasks.push(PullTask {
            label: "model configs",
            volume: vol,
            sub_path: Some(".pi/agent"),
            dst_dir: stage_pi_agent.clone(),
            optional: true,
        });
    }
    if req.copy_workspace
        && let Some(vol) = workspace_vol
    {
        tasks.push(PullTask {
            label: "workspace",
            volume: vol,
            sub_path: None,
            dst_dir: stage_workspace.clone(),
            optional: false,
        });
    }

    let probe_targets: Vec<(&str, Option<&str>)> = tasks
        .iter()
        .map(|t| (t.volume.as_str(), t.sub_path))
        .collect();
    let volume_sizes = match req.source_kind {
        SourceTransportKind::Local => probe_local_volume_sizes(&probe_targets),
        SourceTransportKind::Ssh => {
            probe_remote_volume_sizes(req.ssh.as_ref().expect("validated"), &probe_targets)
        }
    };
    let total_expected_bytes: u64 = tasks
        .iter()
        .filter_map(|t| volume_sizes.get(&t.volume).copied())
        .sum();
    let total_tasks = tasks.len().max(1);
    let mut completed_bytes: u64 = 0;
    let mut total_files_pulled: u64 = 0;

    for (idx, task) in tasks.iter().enumerate() {
        let vol_expected = volume_sizes.get(&task.volume).copied().unwrap_or(0);
        let base_pct = if total_expected_bytes > 0 {
            ((completed_bytes as f64 / total_expected_bytes as f64) * 98.0).clamp(1.0, 98.0)
        } else {
            ((idx as f64 / total_tasks as f64) * 98.0).clamp(1.0, 98.0)
        };
        let start_msg = if vol_expected > 0 {
            format!(
                "Pulling {} ({}) [{}/{}]",
                task.label,
                format_bytes_human(vol_expected),
                idx + 1,
                total_tasks
            )
        } else {
            format!("Pulling {} [{}/{}]", task.label, idx + 1, total_tasks)
        };
        on_stage("pull_files", "running", Some(base_pct), &start_msg);

        let mut last_vol_bytes: u64 = 0;
        let res = pull_volume_for_source_with_progress(
            req,
            &task.volume,
            task.sub_path,
            &task.dst_dir,
            |files, bytes| {
                last_vol_bytes = bytes;
                let done_bytes = completed_bytes.saturating_add(bytes);
                let pct = if total_expected_bytes > 0 {
                    ((done_bytes as f64 / total_expected_bytes as f64) * 98.0).clamp(1.0, 99.0)
                } else {
                    (((idx as f64) + 0.5) / total_tasks as f64 * 98.0).clamp(1.0, 99.0)
                };
                let msg = if total_expected_bytes > 0 {
                    format!(
                        "Pulling {} · {} / {} · {} files",
                        task.label,
                        format_bytes_human(done_bytes),
                        format_bytes_human(total_expected_bytes),
                        total_files_pulled.saturating_add(files)
                    )
                } else {
                    format!(
                        "Pulling {} · {} · {} files",
                        task.label,
                        format_bytes_human(done_bytes),
                        total_files_pulled.saturating_add(files)
                    )
                };
                on_stage("pull_files", "running", Some(pct), &msg);
            },
        );
        match res {
            Ok(files) => {
                total_files_pulled = total_files_pulled.saturating_add(files);
                completed_bytes = completed_bytes.saturating_add(if vol_expected > 0 {
                    vol_expected.max(last_vol_bytes)
                } else {
                    last_vol_bytes
                });
            }
            Err(err) if task.optional => {
                warnings.push(format!(
                    "Could not extract `.pi/agent` model configs from `{}`: {}",
                    task.volume, err.message
                ));
                completed_bytes = completed_bytes.saturating_add(vol_expected);
            }
            Err(err) => return Err(err),
        }
    }

    on_stage(
        "pull_files",
        "completed",
        Some(100.0),
        &format!(
            "Pulled {} files ({})",
            total_files_pulled,
            format_bytes_human(completed_bytes)
        ),
    );

    // 6. Export OutcomeGo PG17 -> Portable Archive v1 via `botseat-db`.
    on_stage(
        "export_db",
        "started",
        Some(0.0),
        "Exporting OutcomeGo database snapshot into Portable Archive v1",
    );
    let encoded_pw =
        percent_encoding::utf8_percent_encode(pg_password, percent_encoding::NON_ALPHANUMERIC);
    let src_db_url = format!(
        "postgres://{pg_user}:{encoded_pw}@127.0.0.1:{}/{pg_db}",
        pg_bridge.local_port()
    );
    let src_pool = PgPoolFactory::connect(&src_db_url, 4)
        .await
        .map_err(|e| CliError::unknown(format!("Failed to connect to OutcomeGo PG17: {e}")))?;

    let mut companion_volumes = Vec::new();
    if req.copy_agent_data && stage_agent_data.is_dir() {
        on_stage(
            "export_db",
            "running",
            Some(3.0),
            "Computing bot data integrity digest",
        );
        let digest = botseat_db::archive::hash_directory_tree(&stage_agent_data)
            .await
            .map_err(|e| CliError::unknown(e.to_string()))?;
        companion_volumes.push(botseat_core::models::CompanionVolume {
            name: "agent-data".into(),
            container_path: "/data/agent-data".into(),
            layer: 2,
            sha256: Some(digest),
        });
    }
    let export_opts = ExportOptions {
        auth_secret: source_auth_secret.clone(),
        control_token: source_control_token,
        asset_root: stage_assets.is_dir().then_some(stage_assets.clone()),
        agent_data_root: stage_agent_data
            .is_dir()
            .then_some(stage_agent_data.clone()),
        pi_agent_dir: stage_pi_agent.is_dir().then_some(stage_pi_agent.clone()),
        workspace_root: stage_workspace.is_dir().then_some(stage_workspace.clone()),
        companion_volumes,
    };
    let exported = botseat_db::archive::legacy_v1::export_for_transfer_with_progress(
        &src_pool,
        &stage_archive,
        &export_opts,
        transfer_key.unwrap_or(&source_auth_secret),
        |pct, msg| {
            let scaled = (4.0 + pct * 0.96).clamp(4.0, 99.0);
            on_stage("export_db", "running", Some(scaled), &msg);
        },
    )
    .await
    .map_err(|e| CliError::unknown(format!("OutcomeGo database export failed: {e}")))?;
    drop(src_pool);
    drop(pg_bridge); // Clean up tunnel & temporary PG bridge immediately after export!

    on_stage(
        "export_db",
        "completed",
        Some(100.0),
        &format!(
            "Exported {} records across {} tables ({} assets)",
            exported.total_records,
            exported.manifest.jsonl_files.len(),
            exported.manifest.assets.len()
        ),
    );

    Ok((source_auth_secret, warnings))
}

fn select_matching_instance(
    instances: &[DiscoveredOutcomeGoInstance],
    req: &MigrationSourceRequest,
) -> CliResult<DiscoveredOutcomeGoInstance> {
    if instances.is_empty() {
        return Err(CliError::invalid_input(
            "No OutcomeGo Docker instance was found on the selected host.",
        ));
    }
    let project = req
        .compose_project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let directory = req
        .install_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut found = instances.iter().filter(|instance| {
        project.is_none_or(|p| instance.compose_project == p)
            && directory.is_none_or(|dir| instance.install_dir.as_deref() == Some(dir))
    });
    match (found.next(), found.next()) {
        (Some(instance), None) => Ok(instance.clone()),
        _ => Err(CliError::invalid_input(
            "Selected OutcomeGo instance changed or is ambiguous. Scan again.",
        )),
    }
}

const MIGRATION_ENV_ALLOWLIST: &[&str] = &[
    "OUTCOMEGO_AUTH_SECRET",
    "BOTSEAT_AUTH_SECRET",
    "OUTCOMEGO_CONTROL_TOKEN",
    "BOTSEAT_CONTROL_TOKEN",
    "POSTGRES_USER",
    "POSTGRES_PASSWORD",
    "POSTGRES_DB",
    "DATABASE_URL",
];

fn merge_allowlisted_env(target: &mut BTreeMap<String, String>, parsed: BTreeMap<String, String>) {
    for (k, v) in parsed {
        if MIGRATION_ENV_ALLOWLIST.contains(&k.as_str()) && !v.trim().is_empty() {
            target.entry(k).or_insert(v);
        }
    }
}

fn read_source_env(
    req: &MigrationSourceRequest,
    instance: &DiscoveredOutcomeGoInstance,
) -> CliResult<BTreeMap<String, String>> {
    let dir = instance
        .install_dir
        .as_deref()
        .or(req.install_dir.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut env_map = BTreeMap::new();
    match req.source_kind {
        SourceTransportKind::Local => {
            if let Some(d) = dir {
                let env_path = Path::new(d).join(".env");
                if env_path.is_file()
                    && let Ok(raw) = std::fs::read_to_string(&env_path)
                {
                    env_map = parse_env_text(&raw);
                }
            }
            for svc in ["server", "postgres"] {
                if let Ok(ids_out) = std::process::Command::new("docker")
                    .args([
                        "ps",
                        "-aq",
                        "--filter",
                        &format!(
                            "label=com.docker.compose.project={}",
                            instance.compose_project
                        ),
                        "--filter",
                        &format!("label=com.docker.compose.service={svc}"),
                    ])
                    .output()
                    && ids_out.status.success()
                    && let Some(cid) = String::from_utf8_lossy(&ids_out.stdout)
                        .lines()
                        .map(str::trim)
                        .find(|s| !s.is_empty())
                    && let Ok(insp) = std::process::Command::new("docker")
                        .args([
                            "inspect",
                            "-f",
                            "{{range .Config.Env}}{{println .}}{{end}}",
                            cid,
                        ])
                        .output()
                    && insp.status.success()
                {
                    merge_allowlisted_env(
                        &mut env_map,
                        parse_env_text(&String::from_utf8_lossy(&insp.stdout)),
                    );
                }
            }
            Ok(env_map)
        }
        SourceTransportKind::Ssh => {
            let ssh = req.ssh.as_ref().expect("validated");
            if let Some(d) = dir {
                let env_path = format!("{}/.env", d.trim_end_matches('/'));
                // Only `cat` when readable so a `root:root 0600` `.env` falls back cleanly to `docker inspect`.
                let cmd = format!(
                    r#"sh -c 'if [ -r "$1" ]; then cat "$1"; fi' _ {p}"#,
                    p = shell_quote(&env_path)
                );
                let raw = run_ssh_text(ssh, &cmd)?;
                env_map = parse_env_text(&raw);
            }
            let proj_q = shell_quote(&instance.compose_project);
            let inspect_cmd = format!(
                r#"sh -c '
PROJ="$1"
for svc in server postgres; do
  cid=$(docker ps -aq --filter "label=com.docker.compose.project=$PROJ" --filter "label=com.docker.compose.service=$svc" 2>/dev/null | head -n1)
  [ -n "$cid" ] || continue
  docker inspect -f "{{{{range .Config.Env}}}}{{{{println .}}}}{{{{end}}}}" "$cid" 2>/dev/null || true
done
' _ {proj_q}"#
            );
            if let Ok(raw) = run_ssh_text(ssh, &inspect_cmd) {
                merge_allowlisted_env(&mut env_map, parse_env_text(&raw));
            }
            Ok(env_map)
        }
    }
}

fn pull_volume_for_source_with_progress<F: FnMut(u64, u64)>(
    req: &MigrationSourceRequest,
    volume_name: &str,
    sub_path: Option<&str>,
    dst_dir: &Path,
    on_progress: F,
) -> CliResult<u64> {
    match req.source_kind {
        SourceTransportKind::Local => {
            pull_local_volume_to_dir_with_progress(volume_name, sub_path, dst_dir, on_progress)
        }
        SourceTransportKind::Ssh => {
            let ssh = req.ssh.as_ref().expect("validated");
            pull_remote_volume_to_dir_with_progress(
                ssh,
                volume_name,
                sub_path,
                dst_dir,
                on_progress,
            )
        }
    }
}

#[test]
fn explicit_selection_never_falls_back_to_another_source() {
    let instance: DiscoveredOutcomeGoInstance = serde_json::from_value(serde_json::json!({
        "id":"one","sourceKind":"local","label":"one","installDir":"/old","composeProject":"one",
        "running":false,"runningServices":[],"volumes":[],"hasPostgresVolume":true,"hasEnvSecrets":true
    })).unwrap();
    for (project, path) in [
        ("other", "/old"),
        ("one", "/other"),
        ("other", "/other"),
        ("one", "/old"),
    ] {
        let request = serde_json::from_value(
            serde_json::json!({"sourceKind":"local","composeProject":project,"installDir":path}),
        )
        .unwrap();
        assert_eq!(
            select_matching_instance(std::slice::from_ref(&instance), &request).is_ok(),
            project == "one" && path == "/old"
        );
    }
}

#[test]
fn resolves_outcomego_and_botseat_legacy_volumes_and_database_url_fallback() {
    let og_vols = vec![
        "outcomego_outcomego_postgres".to_owned(),
        "outcomego_outcomego_assets".to_owned(),
        "outcomego_outcomego_agent_data".to_owned(),
        "outcomego_outcomego_computer_home".to_owned(),
        "outcomego_outcomego_workspace".to_owned(),
    ];
    assert_eq!(
        resolve_legacy_volume_name(&og_vols, "outcomego", "postgres").as_deref(),
        Some("outcomego_outcomego_postgres")
    );
    assert_eq!(
        resolve_legacy_volume_name(&og_vols, "outcomego", "assets").as_deref(),
        Some("outcomego_outcomego_assets")
    );
    assert_eq!(
        resolve_legacy_volume_name(&og_vols, "outcomego", "workspace").as_deref(),
        Some("outcomego_outcomego_workspace")
    );

    let bs_vols = vec!["botseat_botseat_postgres".to_owned()];
    assert_eq!(
        resolve_legacy_volume_name(&bs_vols, "botseat", "postgres").as_deref(),
        Some("botseat_botseat_postgres")
    );

    let v2_vols = vec!["botseat_botseat_worker_pg".to_owned()];
    assert_eq!(
        resolve_legacy_volume_name(&v2_vols, "botseat", "postgres"),
        None
    );

    let (u, p, d) = parse_database_url_credentials(
        "postgresql://outcomego:p%40ss%2Fword@postgres:5432/ogdb?sslmode=disable",
    );
    assert_eq!(u.as_deref(), Some("outcomego"));
    assert_eq!(p.as_deref(), Some("p@ss/word"));
    assert_eq!(d.as_deref(), Some("ogdb"));
}
