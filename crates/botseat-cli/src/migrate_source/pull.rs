//! Unified OutcomeGo -> BotSeat online pull & atomic import orchestrator.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use botseat_db::{ExportOptions, ImportOptions, PgPoolFactory, PortableArchive};
use sqlx::Row;

use crate::errors::{CliError, CliResult};
use crate::migrate_source::local::{
    LocalPgBridgeGuard, discover_local_instances, open_local_pg_bridge, pull_local_volume_to_dir,
    stop_local_outcomego_app_services,
};
use crate::migrate_source::ssh::{
    SshPgTunnelGuard, discover_remote_instances, open_remote_pg_tunnel, pull_remote_volume_to_dir,
    run_ssh_text,
};
use crate::migrate_source::{
    DiscoveredOutcomeGoInstance, MigrationPullSummary, MigrationSourceRequest, SourceTransportKind,
    parse_env_text, resolve_volume_name, shell_quote,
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
    F: FnMut(&str, &str, &str),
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
    let imported = PortableArchive::import_in_transaction(&mut tx, &stage_archive, &import_opts)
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
        "Restoring workspace and agent-data files into BotSeat",
    );
    let mut files = botseat_db::archive::restore::RestoredFiles::default();
    files.restore(&import_opts.asset_root, &target.target_asset_root)?;
    let mut workspace_files_copied = 0u64;
    if req.copy_workspace
        && stage_workspace.is_dir()
        && let Some(dst_ws) = target.target_workspace_root.as_deref()
    {
        workspace_files_copied = files.restore(&stage_workspace, dst_ws)?;
    }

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
    on_stage: &mut impl FnMut(&str, &str, &str),
) -> CliResult<(Vec<u8>, Vec<String>)> {
    req.validate()?;
    req.register_secrets(redactor);

    on_stage(
        "source_prepare",
        "started",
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
    let pg_volume = resolve_volume_name(
        &instance.volumes,
        &instance.compose_project,
        "botseat_postgres",
    )
    .ok_or_else(|| {
        CliError::invalid_input(format!(
            "Selected OutcomeGo instance `{}` does not have a `botseat_postgres` volume.",
            instance.compose_project
        ))
    })?;

    // 2. Read source `.env` (kept strictly in memory, never logged).
    let source_env = read_source_env(req, &instance)?;
    redactor.register_env_map(&source_env);

    let mut warnings = discovered.warnings;
    let source_auth_secret = match source_env
        .get("BOTSEAT_AUTH_SECRET")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        Some(s) => s.as_bytes().to_vec(),
        None => {
            warnings.push(
                "Source OutcomeGo `.env` did not contain `BOTSEAT_AUTH_SECRET`; fell back to local compose default secret (saved voice/transcription API keys may need to be re-entered if a custom secret was used)."
                    .to_owned(),
            );
            b"local-compose-auth-secret-change-me-now".to_vec()
        }
    };
    let source_control_token = source_env
        .get("BOTSEAT_CONTROL_TOKEN")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.as_bytes().to_vec());
    let pg_user = source_env
        .get("POSTGRES_USER")
        .filter(|s| !s.trim().is_empty())
        .map(String::as_str)
        .unwrap_or("botseat");
    let pg_password = source_env
        .get("POSTGRES_PASSWORD")
        .filter(|s| !s.trim().is_empty())
        .map(String::as_str)
        .unwrap_or("botseat-local-only");
    let pg_db = source_env
        .get("POSTGRES_DB")
        .filter(|s| !s.trim().is_empty())
        .map(String::as_str)
        .unwrap_or("botseat");

    let mut report_stopped = |services: &str| {
        on_stage("source_stopped", "completed", services);
        warnings.push(format!(
            "Stopped source services: {services}. Restart manually if needed."
        ));
    };
    // 3. Optionally stop source OutcomeGo app containers for write consistency (keeps source intact).
    if req.stop_source_services {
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
            report_stopped(&stopped);
        }
    }

    let mut stopped_pg = || report_stopped("postgres");
    let on_stop = req
        .stop_source_services
        .then_some(&mut stopped_pg as &mut dyn FnMut());
    // 4. Open temporary PG17 bridge / SSH tunnel.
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

    on_stage(
        "source_prepare",
        "completed",
        &format!(
            "Connected to OutcomeGo `{}` (project `{}`)",
            instance.label, instance.compose_project
        ),
    );

    // 5. Pull companion volumes needed for export & restore into a local temp staging area.
    on_stage(
        "pull_files",
        "started",
        "Pulling OutcomeGo model configs, assets, agent-data, and workspace files",
    );
    let stage_assets = staging.path().join("src-assets");
    let stage_agent_data = staging.path().join("src-agent-data");
    let stage_pi_agent = staging.path().join("src-pi-agent");
    let stage_workspace = staging.path().join("src-workspace");
    let stage_archive = staging.path().join("portable-archive");

    let assets_vol = resolve_volume_name(
        &instance.volumes,
        &instance.compose_project,
        "botseat_assets",
    );
    let agent_data_vol = resolve_volume_name(
        &instance.volumes,
        &instance.compose_project,
        "botseat_agent_data",
    );
    let comp_home_vol = resolve_volume_name(
        &instance.volumes,
        &instance.compose_project,
        "botseat_computer_home",
    );
    let workspace_vol = resolve_volume_name(
        &instance.volumes,
        &instance.compose_project,
        "botseat_workspace",
    );

    if let Some(vol) = &assets_vol {
        let _ = pull_volume_for_source(req, vol, None, &stage_assets)?;
    }
    if let Some(vol) = &agent_data_vol {
        let _ = pull_volume_for_source(req, vol, None, &stage_agent_data)?;
    }
    if let Some(vol) = &comp_home_vol {
        if let Err(err) = pull_volume_for_source(req, vol, Some(".pi/agent"), &stage_pi_agent) {
            warnings.push(format!(
                "Could not extract `.pi/agent` model configs from `{vol}`: {}",
                err.message
            ));
        }
    }
    if req.copy_workspace
        && let Some(vol) = &workspace_vol
    {
        pull_volume_for_source(req, vol, None, &stage_workspace)?;
    }

    on_stage(
        "pull_files",
        "completed",
        "Pulled OutcomeGo volumes and configuration files",
    );

    // 6. Export OutcomeGo PG17 -> Portable Archive v1 via `botseat-db`.
    on_stage(
        "export_db",
        "started",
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
    let exported = botseat_db::archive::legacy_v1::export_for_transfer(
        &src_pool,
        &stage_archive,
        &export_opts,
        transfer_key.unwrap_or(&source_auth_secret),
    )
    .await
    .map_err(|e| CliError::unknown(format!("OutcomeGo database export failed: {e}")))?;
    drop(src_pool);
    drop(pg_bridge); // Clean up tunnel & temporary PG bridge immediately after export!

    on_stage(
        "export_db",
        "completed",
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

fn read_source_env(
    req: &MigrationSourceRequest,
    instance: &DiscoveredOutcomeGoInstance,
) -> CliResult<BTreeMap<String, String>> {
    let Some(dir) = instance
        .install_dir
        .as_deref()
        .or(req.install_dir.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(BTreeMap::new());
    };
    match req.source_kind {
        SourceTransportKind::Local => {
            let env_path = Path::new(dir).join(".env");
            if env_path.is_file() {
                let raw = std::fs::read_to_string(&env_path)?;
                Ok(parse_env_text(&raw))
            } else {
                Ok(BTreeMap::new())
            }
        }
        SourceTransportKind::Ssh => {
            let ssh = req.ssh.as_ref().expect("validated");
            let env_path = format!("{}/.env", dir.trim_end_matches('/'));
            let cmd = format!(
                r#"sh -c 'if [ -f "$1" ]; then cat "$1"; fi' _ {p}"#,
                p = shell_quote(&env_path)
            );
            let raw = run_ssh_text(ssh, &cmd)?;
            Ok(parse_env_text(&raw))
        }
    }
}

fn pull_volume_for_source(
    req: &MigrationSourceRequest,
    volume_name: &str,
    sub_path: Option<&str>,
    dst_dir: &Path,
) -> CliResult<u64> {
    match req.source_kind {
        SourceTransportKind::Local => pull_local_volume_to_dir(volume_name, sub_path, dst_dir),
        SourceTransportKind::Ssh => {
            let ssh = req.ssh.as_ref().expect("validated");
            pull_remote_volume_to_dir(ssh, volume_name, sub_path, dst_dir)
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
