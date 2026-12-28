//! Full durable update transaction with:
//! - True detached OS background worker (`botseat __update-worker`) + continuous foreground follower
//! - `--when-idle` double gate
//! - Managed-engine multi-mirror speed probe + hash-isolated `compose.yaml.images-<hash>.json`
//! - Exact Spec 004 PG17 backup & restore commands (`pg_dump` / `botseat-worker-init --pg-only-maintenance -- pg_dump|psql`)
//! - Strict `releaseVersion` verification (never silently passing missing version)
//! - CLI self-upgrade (`updating-cli` download, verify, stage, handoff, promote)
//! - Error-checked rollback with health re-verification and `ROLLBACK_FAILED` reporting.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use chrono::Utc;
use uuid::Uuid;

use crate::args::UpdateArgs;
use crate::compose::{ComposeProject, expected_services, validate_compose_yaml};
use crate::config::atomic::{append_line_0600, ensure_dir_0700, write_atomic_0600};
use crate::config::env::{DbMode, SpaceEnvResolver, read_env_file, write_env_file};
use crate::config::manifest::{DEFAULT_REPOSITORY, InstallationManifest};
use crate::config::paths::InstallationPaths;
use crate::control_api::{ControlApiClient, format_update_busy_message};
use crate::engine::native::{
    backup_native_postgres, ensure_native_postgres_ready, read_native_daemon_logs,
    restore_native_postgres, set_executable_permissions, start_native_daemon,
    stop_native_daemon_only,
};
use crate::engine::{EngineProvider, detect_host_resources, provider_for_kind};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::guards::lock::{OperationLockGuard, ensure_no_pending_engine_recovery};
use crate::maintenance::disk::{
    DEFAULT_BACKUP_RETENTION_COUNT, register_upgrade_backup, retain_database_backups,
    retain_stack_images,
};
use crate::process::{CommandRunner, CommandSpec, TIMEOUT_READONLY_PROBE};
use crate::redaction::SensitiveRedactor;
use crate::release::image_pull::{
    DEFAULT_IMAGE_MIRRORS, select_fastest_image_prefix, write_compose_image_override,
};
use crate::release::verify::{verify_binary_release, verify_compose_release};
use crate::release::{
    WEB_BUNDLE_ASSET_NAME, check_version_policy, checksums_release_urls_with_base,
    cli_binary_release_urls_with_base, daemon_binary_release_urls_with_base,
    download_with_fallback, extract_web_bundle_to_dir, normalize_version, parse_semver_lenient,
    resolve_latest_release_version, sums_contains_asset, web_bundle_release_urls_with_base,
};
use crate::update::cli_promote::maybe_promote_staged_cli;
use crate::update::durable::{
    PersistedUpdateState, UpdateJobStatus, UpdateJournal, UpdatePhase, follow_update_job,
};

const MIN_UPDATE_DISK_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB
const MIN_NATIVE_UPDATE_DISK_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB

fn normalize_version_lenient(raw: &str) -> String {
    parse_semver_lenient(raw)
        .map(|v| v.to_string())
        .unwrap_or_else(|_| raw.trim().trim_start_matches(['v', 'V']).to_owned())
}

fn resolve_effective_channel<'a>(
    process_env: &'a BTreeMap<String, String>,
    file_env: &'a BTreeMap<String, String>,
    allow_prerelease: bool,
    from_version: &str,
) -> &'a str {
    if let Some(ch) = process_env
        .get("BOTSEAT_UPDATE_CHANNEL")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ch;
    }
    if allow_prerelease {
        return "beta";
    }
    if let Some(ch) = file_env
        .get("BOTSEAT_UPDATE_CHANNEL")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return ch;
    }
    if from_version.contains('-') {
        "beta"
    } else {
        "stable"
    }
}

async fn resolve_update_target_version(
    args: &UpdateArgs,
    process_env: &BTreeMap<String, String>,
    repo: &str,
    channel: &str,
) -> CliResult<String> {
    match args
        .version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(v) if v.eq_ignore_ascii_case("latest") => {
            let api_base = process_env
                .get("BOTSEAT_GITHUB_API_BASE_URL")
                .map(String::as_str);
            resolve_latest_release_version(repo, channel, api_base).await
        }
        Some(v) => normalize_version(v),
        None => {
            // Preserve offline/local explicit asset overrides when `--version` is omitted;
            // otherwise query the latest release for the effective update channel.
            let has_explicit_asset_override = args.compose_url.is_some()
                || process_env
                    .get("BOTSEAT_DAEMON_UPDATE_URL")
                    .is_some_and(|u| !u.trim().is_empty());
            if has_explicit_asset_override {
                normalize_version(env!("CARGO_PKG_VERSION"))
            } else {
                let api_base = process_env
                    .get("BOTSEAT_GITHUB_API_BASE_URL")
                    .map(String::as_str);
                resolve_latest_release_version(repo, channel, api_base).await
            }
        }
    }
}

fn build_worker_args(
    paths: &InstallationPaths,
    job_id: &str,
    target_version: &str,
    args: &UpdateArgs,
) -> Vec<String> {
    let mut worker_args = vec![
        "--dir".to_owned(),
        paths.root.display().to_string(),
        "__update-worker".to_owned(),
        "--job-id".to_owned(),
        job_id.to_owned(),
        "--version".to_owned(),
        target_version.to_owned(),
    ];
    if let Some(r) = &args.repository {
        worker_args.push("--repository".to_owned());
        worker_args.push(r.clone());
    }
    if let Some(u) = &args.compose_url {
        worker_args.push("--compose-url".to_owned());
        worker_args.push(u.clone());
    }
    if let Some(u) = &args.checksum_url {
        worker_args.push("--checksum-url".to_owned());
        worker_args.push(u.clone());
    }
    if let Some(u) = &args.signature_url {
        worker_args.push("--signature-url".to_owned());
        worker_args.push(u.clone());
    }
    if args.force {
        worker_args.push("--force".to_owned());
    }
    if args.allow_downgrade {
        worker_args.push("--allow-downgrade".to_owned());
    }
    if args.allow_prerelease {
        worker_args.push("--allow-prerelease".to_owned());
    }
    if args.allow_unsigned {
        worker_args.push("--allow-unsigned".to_owned());
    }
    if args.when_idle {
        worker_args.push("--when-idle".to_owned());
    }
    worker_args
}

fn staged_cli_path(paths: &InstallationPaths, target_version: &str) -> PathBuf {
    #[cfg(windows)]
    {
        paths
            .root
            .join(format!("botseat-cli-staged-{target_version}.exe"))
    }
    #[cfg(not(windows))]
    {
        paths
            .root
            .join(format!("botseat-cli-staged-{target_version}"))
    }
}

/// Result of executing or attaching to a durable update.
#[derive(Debug, Clone)]
pub struct UpdateOutcome {
    pub job_id: String,
    pub from_version: String,
    pub target_version: String,
    pub attached_existing: bool,
    pub output_lines: Vec<String>,
    pub already_streamed: bool,
}

/// Foreground entrypoint for `botseat update`:
/// 1. If an active background update worker is already running:
///    - matching target version (or omitted `--version`) -> continuously tail `update-events.jsonl`
///    - conflicting target version -> return `BUSY` (exit 3)
/// 2. If `runner.supports_detached_worker()` (production OS runner):
///    - resolve target version, pre-validate policy/space, generate `job_id`, spawn real detached
///      `botseat __update-worker` via `CommandRunner::spawn_detached`, and continuously tail
///      `update-events.jsonl` until done!
/// 3. Otherwise (mock runner in unit/integration tests): run transaction inline.
pub async fn run_update_frontend(
    paths: &InstallationPaths,
    args: &UpdateArgs,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
    control_base_url_override: Option<&str>,
    stream_to_stdout: bool,
) -> CliResult<UpdateOutcome> {
    ensure_no_pending_engine_recovery(paths)?;

    let manifest = InstallationManifest::read(&paths.manifest_file())?;
    let from_version = normalize_version_lenient(&manifest.version);
    let file_env_for_resolve = read_env_file(&paths.env_file()).unwrap_or_default();
    let effective_channel = resolve_effective_channel(
        process_env,
        &file_env_for_resolve,
        args.allow_prerelease,
        &from_version,
    );
    let repo_for_resolve = args
        .repository
        .clone()
        .unwrap_or_else(|| manifest.repository.clone());

    // 1. Attach to an already running detached background worker (avoid unnecessary network lookups
    //    when `--version` was omitted).
    if let Some(existing) = PersistedUpdateState::read_optional(&paths.update_state_file())?
        && existing.is_active()
    {
        if args.version.is_some() {
            let requested = resolve_update_target_version(
                args,
                process_env,
                &repo_for_resolve,
                effective_channel,
            )
            .await?;
            if let Some(active_target) = &existing.target_version
                && normalize_version_lenient(active_target) != requested
            {
                return Err(CliError::busy(format!(
                    "An update to `{active_target}` is already in progress (job {}); cannot start update to `{requested}`.",
                    existing.job_id
                )));
            }
        }
        let (final_state, lines) = follow_update_job(
            paths,
            &existing.job_id,
            existing.worker_pid,
            args.json_progress,
            stream_to_stdout,
        )
        .await?;
        return Ok(UpdateOutcome {
            job_id: final_state.job_id,
            from_version: final_state.from_version,
            target_version: final_state.target_version.unwrap_or(from_version),
            attached_existing: true,
            output_lines: lines,
            already_streamed: stream_to_stdout,
        });
    }

    // 2. Production OS runner -> spawn real detached background worker (`botseat __update-worker`).
    if runner.supports_detached_worker() {
        let target_version =
            resolve_update_target_version(args, process_env, &repo_for_resolve, effective_channel)
                .await?;

        // Fast upfront policy validation before spawning background process.
        let file_env = read_env_file(&paths.env_file())?;
        let _ = SpaceEnvResolver::resolve(process_env, &file_env)?;
        let channel =
            resolve_effective_channel(process_env, &file_env, args.allow_prerelease, &from_version);
        check_version_policy(
            &from_version,
            &target_version,
            channel,
            args.allow_downgrade,
            args.allow_prerelease,
            args.force,
        )?;

        let job_id = Uuid::new_v4().to_string();
        let exe = crate::process::current_exe_path().map_err(|e| {
            CliError::unknown(format!("Cannot resolve current botseat binary: {e}"))
        })?;

        let worker_args = build_worker_args(paths, &job_id, &target_version, args);

        let mut spec = CommandSpec::new(exe.display().to_string())
            .args(worker_args)
            .cwd(paths.root.clone());
        for (k, v) in process_env {
            if matches!(
                k.as_str(),
                "BOTSEAT_CLI_UPDATE_SOURCE" | "BOTSEAT_CLI_UPDATE_VERSION"
            ) {
                continue;
            }
            spec = spec.env(k, v);
        }
        spec = spec.env("BOTSEAT_UPDATE_WORKER_JOB", &job_id).env(
            "BOTSEAT_CLI_UPDATE_FOLLOWER_PID",
            std::process::id().to_string(),
        );

        let pid = runner.spawn_detached(&spec, &paths.update_log_file())?;
        let (final_state, lines) = follow_update_job(
            paths,
            &job_id,
            Some(pid),
            args.json_progress,
            stream_to_stdout,
        )
        .await?;
        return Ok(UpdateOutcome {
            job_id: final_state.job_id,
            from_version: final_state.from_version,
            target_version: final_state.target_version.unwrap_or(target_version),
            attached_existing: false,
            output_lines: lines,
            already_streamed: stream_to_stdout,
        });
    }

    // 3. In-process execution for deterministic mock tests.
    run_update_worker(
        paths,
        args,
        None,
        process_env,
        runner,
        control_base_url_override,
        stream_to_stdout,
    )
    .await
}

/// Core durable update worker transaction (executed inside detached `botseat __update-worker`
/// or inline during mock tests).
pub async fn run_update_worker(
    paths: &InstallationPaths,
    args: &UpdateArgs,
    job_id: Option<String>,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
    control_base_url_override: Option<&str>,
    stream_to_stdout: bool,
) -> CliResult<UpdateOutcome> {
    ensure_no_pending_engine_recovery(paths)?;

    let mut manifest = InstallationManifest::read(&paths.manifest_file())?;
    let from_version = normalize_version_lenient(&manifest.version);

    let mut lock = Some(OperationLockGuard::acquire(paths, "update")?);

    let mut file_env = read_env_file(&paths.env_file())?;
    let mut redactor = SensitiveRedactor::new();
    redactor.register_env_map(&file_env);
    redactor.register_env_map(process_env);

    // Unified space/DB resolver (Fail-Closed on enterprise missing external DB).
    let resolved = SpaceEnvResolver::resolve(process_env, &file_env)?;

    let channel =
        resolve_effective_channel(process_env, &file_env, args.allow_prerelease, &from_version);

    let repo_for_resolve = args
        .repository
        .clone()
        .unwrap_or_else(|| manifest.repository.clone());
    let target_version =
        resolve_update_target_version(args, process_env, &repo_for_resolve, channel).await?;

    check_version_policy(
        &from_version,
        &target_version,
        channel,
        args.allow_downgrade,
        args.allow_prerelease,
        args.force,
    )?;

    let mut journal = UpdateJournal::resume_or_start(
        paths.clone(),
        job_id,
        from_version.clone(),
        Some(target_version.clone()),
        redactor.clone(),
        args.json_progress,
        stream_to_stdout,
    )?;

    let repo = args
        .repository
        .clone()
        .unwrap_or_else(|| manifest.repository.clone());
    let repo_eff = if repo.trim().is_empty() {
        DEFAULT_REPOSITORY.to_owned()
    } else {
        repo
    };

    let release_base_override = process_env
        .get("BOTSEAT_RELEASE_BASE_URL")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Phase: CLI self-upgrade pre-staging & handoff (OutcomeGo durable-update model).
    // When target > current CLI version and not yet handed off:
    // 1. Download & cryptographically verify the target CLI binary before touching compose/daemon.
    // 2. Smoke-test `<staged> --version` and probe `__update-worker` support.
    // 3. When running under a real OS runner with a real BotSeat CLI binary, release the update lock,
    //    hand off the exact `job_id` to the newly staged CLI so the target release's own CLI drives
    //    the migration/verification/self-promotion, and exit cleanly.
    // 4. For mock runners or synthetic test stubs (e.g. shell scripts), fall back to in-process
    //    staging and promote after health verification succeeds.
    let mut staged_promote_env: Option<BTreeMap<String, String>> = None;
    let explicit_cli_url = process_env
        .get("BOTSEAT_CLI_UPDATE_URL")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let offline_compose_only = (args
        .compose_url
        .as_deref()
        .is_some_and(|u| u.starts_with("file://"))
        || process_env
            .get("BOTSEAT_DAEMON_UPDATE_URL")
            .is_some_and(|u| u.trim().starts_with("file://")))
        && explicit_cli_url.is_none();
    if !process_env.contains_key("BOTSEAT_CLI_UPDATE_SOURCE")
        && !offline_compose_only
        && let (Ok(cur_cli), Ok(tgt_cli)) = (
            parse_semver_lenient(env!("CARGO_PKG_VERSION")),
            parse_semver_lenient(&target_version),
        )
        && tgt_cli > cur_cli
    {
        journal.transition(
            UpdatePhase::UpdatingCli,
            UpdateJobStatus::Running,
            format!("Downloading and verifying BotSeat {target_version} command-line tools"),
        )?;
        let (asset_name, default_bin_urls, default_sig_urls) =
            cli_binary_release_urls_with_base(&repo_eff, &target_version, release_base_override);
        let bin_urls: Vec<String> = match explicit_cli_url {
            Some(u) => vec![u.to_owned()],
            None => default_bin_urls,
        };
        let bin_bytes = download_with_fallback(&bin_urls, Duration::from_secs(60))
            .await
            .inspect_err(|e| {
                let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
            })?;
        let sums_urls: Vec<String> = match &args.checksum_url {
            Some(u) => vec![u.clone()],
            None => {
                checksums_release_urls_with_base(&repo_eff, &target_version, release_base_override)
            }
        };
        let sums_text = String::from_utf8_lossy(
            &download_with_fallback(&sums_urls, Duration::from_secs(20))
                .await
                .inspect_err(|e| {
                    let _ =
                        journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
                })?,
        )
        .into_owned();
        let sig_bytes = if args.allow_unsigned {
            None
        } else {
            Some(
                download_with_fallback(&default_sig_urls, Duration::from_secs(20))
                    .await
                    .inspect_err(|e| {
                        let _ = journal.transition(
                            UpdatePhase::Error,
                            UpdateJobStatus::Error,
                            &e.message,
                        );
                    })?,
            )
        };
        verify_binary_release(
            &asset_name,
            &bin_bytes,
            &sums_text,
            sig_bytes.as_deref(),
            &repo_eff,
            &target_version,
            args.allow_unsigned,
        )
        .inspect_err(|e| {
            let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
        })?;
        let staged_path = staged_cli_path(paths, &target_version);
        write_atomic_0600(&staged_path, &bin_bytes)?;
        set_executable_permissions(&staged_path)?;

        let mut promote_env = process_env.clone();
        promote_env.insert(
            "BOTSEAT_CLI_UPDATE_SOURCE".to_owned(),
            staged_path.display().to_string(),
        );
        promote_env.insert(
            "BOTSEAT_CLI_UPDATE_VERSION".to_owned(),
            target_version.clone(),
        );
        if promote_env
            .get("BOTSEAT_CLI_UPDATE_TARGET")
            .is_none_or(|s| s.trim().is_empty())
            && let Ok(cur_exe) = crate::process::current_exe_path()
        {
            promote_env.insert(
                "BOTSEAT_CLI_UPDATE_TARGET".to_owned(),
                cur_exe.display().to_string(),
            );
        }
        if promote_env
            .get("BOTSEAT_CLI_UPDATE_FOLLOWER_PID")
            .is_none_or(|s| s.trim().is_empty())
        {
            promote_env.insert(
                "BOTSEAT_CLI_UPDATE_FOLLOWER_PID".to_owned(),
                std::process::id().to_string(),
            );
        }

        let _ = append_line_0600(
            &paths.update_log_file(),
            &format!("Staged verified CLI binary at {}", staged_path.display()),
        );

        if runner.supports_detached_worker() {
            // Smoke-test the staged CLI binary before handing off execution.
            let ver_probe = runner.run(
                &CommandSpec::new(staged_path.display().to_string())
                    .args(["--version"])
                    .timeout(Some(Duration::from_secs(10))),
            );
            match ver_probe {
                Ok(out)
                    if out.success()
                        && (out.stdout.contains(&target_version)
                            || out.stderr.contains(&target_version)) => {}
                Ok(out) => {
                    let _ = std::fs::remove_file(&staged_path);
                    let err = CliError::new(
                        DeployErrorCode::AssetVerificationFailed,
                        format!(
                            "Staged BotSeat {target_version} CLI failed `--version` check (exit {}): {}{}",
                            out.status,
                            out.stdout.trim(),
                            out.stderr.trim()
                        ),
                    );
                    let _ = journal.transition(
                        UpdatePhase::Error,
                        UpdateJobStatus::Error,
                        &err.message,
                    );
                    return Err(err);
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&staged_path);
                    let err = CliError::new(
                        DeployErrorCode::AssetVerificationFailed,
                        format!("Failed executing staged BotSeat {target_version} CLI: {e}"),
                    );
                    let _ = journal.transition(
                        UpdatePhase::Error,
                        UpdateJobStatus::Error,
                        &err.message,
                    );
                    return Err(err);
                }
            }

            // Probe whether the staged binary supports `__update-worker` handoff (true for all
            // real BotSeat CLI binaries; false for minimal shell stubs used in synthetic tests).
            let supports_handoff = runner
                .run(
                    &CommandSpec::new(staged_path.display().to_string())
                        .args(["__update-worker", "--help"])
                        .timeout(Some(Duration::from_secs(10))),
                )
                .is_ok_and(|out| out.success() && out.stdout.contains("--job-id"));

            if supports_handoff {
                let job_id_str = journal.state().job_id.clone();
                let handoff_args = build_worker_args(paths, &job_id_str, &target_version, args);
                let mut handoff_spec = CommandSpec::new(staged_path.display().to_string())
                    .args(handoff_args)
                    .cwd(paths.root.clone());
                for (k, v) in &promote_env {
                    handoff_spec = handoff_spec.env(k, v);
                }
                handoff_spec = handoff_spec.env("BOTSEAT_UPDATE_WORKER_JOB", &job_id_str);

                // Release update lock before spawning so the handed-off CLI worker acquires it cleanly.
                drop(lock.take());
                match runner.spawn_detached(&handoff_spec, &paths.update_log_file()) {
                    Ok(handoff_pid) => {
                        journal.handoff_to_pid(handoff_pid)?;
                        let _ = append_line_0600(
                            &paths.update_log_file(),
                            &format!(
                                "Handed off update job {job_id_str} to BotSeat {target_version} CLI (PID {handoff_pid})"
                            ),
                        );
                        return Ok(UpdateOutcome {
                            job_id: job_id_str,
                            from_version,
                            target_version,
                            attached_existing: false,
                            output_lines: journal.emitted_lines().to_vec(),
                            already_streamed: stream_to_stdout && args.json_progress,
                        });
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&staged_path);
                        let _ = journal.transition(
                            UpdatePhase::Error,
                            UpdateJobStatus::Error,
                            format!(
                                "Failed handing off update to BotSeat {target_version} CLI: {e}"
                            ),
                        );
                        return Err(e);
                    }
                }
            }
        }

        staged_promote_env = Some(promote_env);
    }

    // OutcomeGo parity: short-circuit cleanly when already on `target_version` (unless `--force`).
    let already_at_target = parse_semver_lenient(&from_version).ok()
        == parse_semver_lenient(&target_version).ok()
        && !args.force;
    if already_at_target {
        let effective_promote_env = staged_promote_env.as_ref().or_else(|| {
            process_env
                .contains_key("BOTSEAT_CLI_UPDATE_SOURCE")
                .then_some(process_env)
        });
        let promoted_cli = if let Some(promote_env) = effective_promote_env {
            journal.transition(
                UpdatePhase::UpdatingCli,
                UpdateJobStatus::Running,
                format!("Installing BotSeat {target_version} command-line tools"),
            )?;
            maybe_promote_staged_cli(promote_env).inspect_err(|e| {
                let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
            })?
        } else {
            false
        };
        let done_msg = if promoted_cli {
            format!("BotSeat {target_version} and its command-line tools are up to date")
        } else {
            format!("BotSeat {target_version} is already installed")
        };
        journal.transition(UpdatePhase::Complete, UpdateJobStatus::Complete, &done_msg)?;
        let output_lines = if args.json_progress {
            journal.emitted_lines().to_vec()
        } else {
            vec![format!("{done_msg}.")]
        };
        return Ok(UpdateOutcome {
            job_id: journal.state().job_id.clone(),
            from_version,
            target_version,
            attached_existing: false,
            output_lines,
            already_streamed: stream_to_stdout && args.json_progress,
        });
    }

    let provider = provider_for_kind(manifest.engine.kind, paths);
    let project = ComposeProject::from_installation(paths, &manifest);
    if !manifest.engine.kind.is_native() {
        project.check_no_legacy_volume_conflict(provider.as_ref(), runner, &resolved)?;
    }

    // Ensure engine ready.
    provider.ensure_ready(runner)?;

    let api_port: u16 = file_env
        .get("BOTSEAT_API_PORT")
        .and_then(|s| s.parse().ok())
        .unwrap_or(8787);
    let control_token = file_env
        .get("BOTSEAT_CONTROL_TOKEN")
        .cloned()
        .unwrap_or_default();
    let effective_ctrl_override = control_base_url_override
        .map(ToOwned::to_owned)
        .or_else(|| process_env.get("BOTSEAT_CONTROL_BASE_URL").cloned());
    let api_client = match &effective_ctrl_override {
        Some(url) => ControlApiClient::with_base_url(url, &control_token, Duration::from_secs(10))?,
        None => ControlApiClient::new(api_port, &control_token, Duration::from_secs(10))?,
    };

    let when_idle = args.when_idle
        || process_env
            .get("BOTSEAT_UPDATE_WHEN_IDLE")
            .map(String::as_str)
            == Some("1");

    // First `--when-idle` busy-bots gate (zero side effects before download/pull).
    if when_idle {
        check_bots_idle(&api_client).await.inspect_err(|e| {
            let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
        })?;
    }

    // Native installation (`EngineKind::Native`): upgrade `botseat-daemon` (+ optional `botseat-web.tar.gz`)
    // directly on the host with local PG17 backup/restore and automatic rollback, zero Docker/Compose.
    if manifest.engine.kind.is_native() {
        return run_native_update_worker(
            paths,
            args,
            process_env,
            runner,
            &api_client,
            &mut manifest,
            &mut file_env,
            &redactor,
            &mut journal,
            &repo_eff,
            release_base_override,
            &from_version,
            &target_version,
            when_idle,
            staged_promote_env,
            stream_to_stdout,
        )
        .await;
    }

    // Phase: downloading + verifying compose release.
    journal.transition(
        UpdatePhase::Downloading,
        UpdateJobStatus::Running,
        format!("Downloading and verifying BotSeat {target_version} release"),
    )?;

    let compose_urls = match &args.compose_url {
        Some(u) => vec![u.clone()],
        None => crate::release::compose_release_urls_with_base(
            &repo_eff,
            &target_version,
            release_base_override,
        ),
    };
    let compose_bytes = download_with_fallback(&compose_urls, Duration::from_secs(30))
        .await
        .inspect_err(|e| {
            let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
        })?;

    let sums_bytes = match &args.checksum_url {
        Some(u) => download_with_fallback(std::slice::from_ref(u), Duration::from_secs(20)).await?,
        None => {
            if args.allow_unsigned && args.compose_url.is_some() {
                let digest = crate::release::verify::sha256_hex(&compose_bytes);
                format!("{digest}  compose.yaml\n").into_bytes()
            } else {
                download_with_fallback(
                    &crate::release::checksums_release_urls_with_base(
                        &repo_eff,
                        &target_version,
                        release_base_override,
                    ),
                    Duration::from_secs(20),
                )
                .await?
            }
        }
    };
    let sums_text = String::from_utf8_lossy(&sums_bytes).into_owned();

    let sig_bytes = if args.allow_unsigned {
        None
    } else {
        let sig_urls = match &args.signature_url {
            Some(u) => vec![u.clone()],
            None => crate::release::signature_release_urls_with_base(
                &repo_eff,
                &target_version,
                release_base_override,
            ),
        };
        Some(download_with_fallback(&sig_urls, Duration::from_secs(20)).await?)
    };

    verify_compose_release(
        &compose_bytes,
        &sums_text,
        sig_bytes.as_deref(),
        &repo_eff,
        &target_version,
        args.allow_unsigned,
    )
    .inspect_err(|e| {
        let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
    })?;

    // Check minimum 4 GiB free disk space.
    let host = detect_host_resources(&paths.root);
    if host.free_disk_bytes < MIN_UPDATE_DISK_BYTES {
        let err = CliError::new(
            DeployErrorCode::DiskSpaceLow,
            format!(
                "At least 4 GiB free disk space is required before updating (found {:.2} GiB).",
                host.free_disk_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
            ),
        )
        .with_action(
            "free-disk",
            Some("Free at least 4 GiB of disk space and retry.".to_owned()),
        );
        let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &err.message);
        return Err(err);
    }

    // Stage `compose.yaml.next` and validate via `docker compose config --quiet`.
    write_atomic_0600(&paths.compose_next_file(), &compose_bytes)?;
    let cfg_check = project.config_quiet(
        provider.as_ref(),
        runner,
        Some(&paths.compose_next_file().display().to_string()),
    )?;
    if !cfg_check.success() {
        let _ = std::fs::remove_file(paths.compose_next_file());
        let err = CliError::new(
            DeployErrorCode::AssetVerificationFailed,
            format!(
                "Staged compose.yaml.next failed `docker compose config`: {}",
                redactor.redact(cfg_check.stderr.trim())
            ),
        );
        let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &err.message);
        return Err(err);
    }

    // Collect currently running stack image IDs for `image-retention.json`.
    let previous_images = collect_stack_image_ids(&project, provider.as_ref(), runner);

    // Phase: pulling new dual-container images (P1-7: managed engine probes fastest mirror & writes override).
    journal.transition(
        UpdatePhase::Pulling,
        UpdateJobStatus::Running,
        format!("Pulling BotSeat {target_version} container images"),
    )?;
    let mut extra_pull_files = vec![paths.compose_next_file().display().to_string()];
    let mut auto_mirror_override: Option<std::path::PathBuf> = None;
    if manifest.engine.kind.is_managed()
        && String::from_utf8_lossy(&compose_bytes).contains("ghcr.io/jingyi0605")
    {
        let fastest =
            select_fastest_image_prefix(DEFAULT_IMAGE_MIRRORS, Duration::from_secs(3)).await;
        if fastest != DEFAULT_IMAGE_MIRRORS[0]
            && let Ok(ov_path) =
                write_compose_image_override(paths, &compose_bytes, &fastest, &target_version)
        {
            extra_pull_files.push(ov_path.display().to_string());
            auto_mirror_override = Some(ov_path);
        }
    }
    let mut pull_out = project.pull(provider.as_ref(), runner, &extra_pull_files)?;
    if !pull_out.success()
        && let Some(ov_path) = auto_mirror_override
    {
        let _ = std::fs::remove_file(&ov_path);
        let fallback_files = vec![paths.compose_next_file().display().to_string()];
        pull_out = project.pull(provider.as_ref(), runner, &fallback_files)?;
    }
    if !pull_out.success() {
        let _ = std::fs::remove_file(paths.compose_next_file());
        let err = CliError::new(
            DeployErrorCode::ImagePullFailed,
            format!(
                "Failed to pull BotSeat {target_version} images: {}",
                redactor.redact(pull_out.stderr.trim())
            ),
        );
        let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &err.message);
        return Err(err);
    }

    // Second `--when-idle` gate right before stopping containers (zero side effects on busy).
    if when_idle && let Err(err) = check_bots_idle(&api_client).await {
        let _ = std::fs::remove_file(paths.compose_next_file());
        let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &err.message);
        return Err(err);
    }

    // Snapshot previous configuration files for atomic rollback.
    let old_compose = std::fs::read(paths.compose_file()).ok();
    let old_env_raw = std::fs::read(paths.env_file()).ok();
    let old_compose_local = std::fs::read(paths.compose_local_file()).ok();
    let old_manifest = manifest.clone();

    // Phase: backing-up (exact Spec 004 contract: NEVER stop `worker` before online `pg_dump`!).
    journal.transition(
        UpdatePhase::BackingUp,
        UpdateJobStatus::Running,
        match resolved.db_mode {
            DbMode::Embedded => "Creating pre-update PostgreSQL 17 backup (maintenance mode)",
            DbMode::External => {
                "External database mode detected; skipping destructive local pg_dump/dropdb"
            }
        },
    )?;

    let mut created_backup_file: Option<(String, PathBuf)> = None;
    if resolved.db_mode == DbMode::Embedded {
        // Step 1: Stop `computer` first (30s grace) ONLY when local `computer` service is enabled.
        let expected_svcs = expected_services(&file_env);
        if expected_svcs.iter().any(|s| s == "computer") {
            let stop_comp = project.stop_service(provider.as_ref(), runner, "computer", 30)?;
            if !stop_comp.success() {
                let _ = append_line_0600(
                    &paths.update_log_file(),
                    &format!(
                        "Warning stopping computer before backup: {}",
                        stop_comp.stderr.trim()
                    ),
                );
            }
        }

        // Step 2: Online maintenance-mode `pg_dump` while `worker` + embedded PG17 are STILL running.
        ensure_dir_0700(&paths.backups_dir())?;
        let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
        let short_id = &Uuid::new_v4().to_string()[..8];
        let backup_name =
            format!("postgres-{from_version}-before-{target_version}-{ts}-{short_id}.sql");
        let backup_path = paths.backups_dir().join(&backup_name);

        let dump_out = project.run_with_timeout(
            provider.as_ref(),
            runner,
            &[
                "exec".to_owned(),
                "-T".to_owned(),
                "worker".to_owned(),
                "pg_dump".to_owned(),
                "-U".to_owned(),
                "botseat".to_owned(),
                "-d".to_owned(),
                "botseat".to_owned(),
                "--clean".to_owned(),
                "--if-exists".to_owned(),
            ],
            Some(Duration::from_secs(300)),
        )?;

        let dump_bytes = if dump_out.success() && !dump_out.stdout.trim().is_empty() {
            dump_out.stdout.into_bytes()
        } else {
            // Fallback to Spec 004 standalone PG-only offline maintenance entrypoint:
            // stops worker first, starts PG17 ONLY without daemon/migrations, then runs pg_dump.
            let _ = project.stop_service(provider.as_ref(), runner, "worker", 60);
            let pg_only = project.run_with_timeout(
                provider.as_ref(),
                runner,
                &[
                    "run".to_owned(),
                    "--rm".to_owned(),
                    "--no-deps".to_owned(),
                    "--entrypoint".to_owned(),
                    "botseat-worker-init".to_owned(),
                    "worker".to_owned(),
                    "--pg-only-maintenance".to_owned(),
                    "--".to_owned(),
                    "pg_dump".to_owned(),
                    "-U".to_owned(),
                    "botseat".to_owned(),
                    "-d".to_owned(),
                    "botseat".to_owned(),
                    "--clean".to_owned(),
                    "--if-exists".to_owned(),
                ],
                Some(Duration::from_secs(300)),
            )?;
            if !pg_only.success() || pg_only.stdout.trim().is_empty() {
                let _ = std::fs::remove_file(paths.compose_next_file());
                let _ = project.up(provider.as_ref(), runner);
                let err = CliError::unknown(format!(
                    "Pre-update embedded PG17 backup failed: {}",
                    redactor.redact(pg_only.stderr.trim())
                ));
                let _ =
                    journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &err.message);
                return Err(err);
            }
            pg_only.stdout.into_bytes()
        };

        write_atomic_0600(&backup_path, &dump_bytes)?;
        register_upgrade_backup(
            paths,
            &backup_name,
            &from_version,
            &target_version,
            dump_bytes.len() as u64,
        )?;
        journal.set_backup_path(backup_path.display().to_string());
        created_backup_file = Some((backup_name, backup_path));

        // Step 3: Gracefully stop `worker` (60s grace) AFTER dump is safely flushed.
        let stop_w = project.stop_service(provider.as_ref(), runner, "worker", 60)?;
        if !stop_w.success() {
            let _ = append_line_0600(
                &paths.update_log_file(),
                &format!(
                    "Warning stopping worker after backup: {}",
                    stop_w.stderr.trim()
                ),
            );
        }
    } else {
        // External PG17 (personal external or enterprise): skip local dropdb/dump, gracefully stop stack.
        let stop_all = project.stop(provider.as_ref(), runner, 60)?;
        if !stop_all.success() {
            let _ = append_line_0600(
                &paths.update_log_file(),
                &format!(
                    "Warning stopping stack before external DB update: {}",
                    stop_all.stderr.trim()
                ),
            );
        }
    }

    // Phase: restarting with new verified compose & `.env`.
    journal.transition(
        UpdatePhase::Restarting,
        UpdateJobStatus::Running,
        format!(
            "Applying BotSeat {target_version} configuration and starting dual-container stack"
        ),
    )?;

    let verify_timeout_ms: u64 = process_env
        .get("BOTSEAT_UPDATE_VERIFY_TIMEOUT_MS")
        .and_then(|s| s.parse().ok())
        .unwrap_or(30_000);

    let apply_and_verify: CliResult<()> = async {
        validate_compose_yaml(&String::from_utf8_lossy(&compose_bytes))?;
        write_atomic_0600(&paths.compose_file(), &compose_bytes)?;
        let _ = std::fs::remove_file(paths.compose_next_file());

        file_env.insert("BOTSEAT_VERSION".to_owned(), target_version.clone());
        write_env_file(&paths.env_file(), &file_env)?;

        let up_out = project.up(provider.as_ref(), runner)?;
        if !up_out.success() {
            return Err(CliError::new(
                DeployErrorCode::StackStartFailed,
                format!(
                    "Updated stack failed to start: {}",
                    redactor.redact(up_out.stderr.trim())
                ),
            ));
        }

        // Phase: verifying `/api/v0/health` returns `ready` and STRICTLY matches expected version.
        journal.transition(
            UpdatePhase::Verifying,
            UpdateJobStatus::Running,
            format!("Verifying BotSeat {target_version} health endpoint"),
        )?;
        verify_updated_health(
            &api_client,
            &target_version,
            Duration::from_millis(verify_timeout_ms),
        )
        .await?;

        Ok(())
    }
    .await;

    if let Err(err) = apply_and_verify {
        // Automatic rollback path (P1-12: NEVER swallow rollback errors, re-verify old health!).
        journal.transition(
            UpdatePhase::RollingBack,
            UpdateJobStatus::Running,
            format!(
                "Update verification failed ({}); rolling back to {from_version}",
                err.message
            ),
        )?;

        let ps_diag = project
            .run_with_timeout(
                provider.as_ref(),
                runner,
                &["ps".to_owned()],
                Some(TIMEOUT_READONLY_PROBE),
            )
            .map(|o| o.stdout)
            .unwrap_or_default();
        let worker_logs = project
            .run_with_timeout(
                provider.as_ref(),
                runner,
                &[
                    "logs".to_owned(),
                    "--tail".to_owned(),
                    "200".to_owned(),
                    "worker".to_owned(),
                ],
                Some(TIMEOUT_READONLY_PROBE),
            )
            .map(|o| format!("{}\n{}", o.stdout, o.stderr))
            .unwrap_or_default();
        let diag_block = redactor.redact(&format!(
            "=== UPDATE ROLLBACK {} -> {} ===\nerror: {}\n--- compose ps ---\n{}\n--- worker logs ---\n{}\n",
            from_version, target_version, err.message, ps_diag, worker_logs
        ));
        let _ = append_line_0600(&paths.update_log_file(), &diag_block);

        let mut rollback_errors: Vec<String> = Vec::new();

        // 1. Stop failed new stack with full 60s grace.
        match project.stop(provider.as_ref(), runner, 60) {
            Ok(out) if out.success() => {}
            Ok(out) => rollback_errors.push(format!("stop failed stack: {}", out.stderr.trim())),
            Err(e) => rollback_errors.push(format!("stop failed stack: {e}")),
        }

        // 2. Restore previous configuration files atomically.
        if let Some(bytes) = old_compose
            && let Err(e) = write_atomic_0600(&paths.compose_file(), &bytes)
        {
            rollback_errors.push(format!("restore compose.yaml: {e}"));
        }
        if let Some(bytes) = old_env_raw
            && let Err(e) = write_atomic_0600(&paths.env_file(), &bytes)
        {
            rollback_errors.push(format!("restore .env: {e}"));
        }
        if let Some(bytes) = old_compose_local
            && let Err(e) = write_atomic_0600(&paths.compose_local_file(), &bytes)
        {
            rollback_errors.push(format!("restore compose.local.yaml: {e}"));
        }
        if let Err(e) = old_manifest.write(&paths.manifest_file()) {
            rollback_errors.push(format!("restore installation.json: {e}"));
        }

        // 3. Personal embedded PG17 ONLY: restore backup via exact Spec 004 PG-only maintenance command.
        if resolved.db_mode == DbMode::Embedded
            && let Some((_, backup_path)) = &created_backup_file
        {
            match std::fs::read(backup_path) {
                Ok(sql_bytes) => {
                    let mut restore_spec = provider
                        .compose_command(
                            paths,
                            manifest.effective_project_name(),
                            &project.compose_files(),
                            &[
                                "run".to_owned(),
                                "--rm".to_owned(),
                                "-T".to_owned(),
                                "--no-deps".to_owned(),
                                "--entrypoint".to_owned(),
                                "botseat-worker-init".to_owned(),
                                "worker".to_owned(),
                                "--pg-only-maintenance".to_owned(),
                                "--".to_owned(),
                                "psql".to_owned(),
                                "-v".to_owned(),
                                "ON_ERROR_STOP=1".to_owned(),
                                "-U".to_owned(),
                                "botseat".to_owned(),
                                "-d".to_owned(),
                                "botseat".to_owned(),
                            ],
                        )
                        .timeout(Some(Duration::from_secs(300)));
                    restore_spec.stdin = Some(sql_bytes);
                    match runner.run(&restore_spec) {
                        Ok(out) if out.success() => {}
                        Ok(out) => rollback_errors.push(format!(
                            "PG-only restore failed: {}",
                            redactor.redact(out.stderr.trim())
                        )),
                        Err(e) => rollback_errors.push(format!("PG-only restore error: {e}")),
                    }
                }
                Err(e) => {
                    rollback_errors.push(format!("read backup {}: {e}", backup_path.display()))
                }
            }
        }

        // 4. Restart previous known-good stack and verify health of restored version.
        match project.up(provider.as_ref(), runner) {
            Ok(out) if out.success() => {
                if let Err(he) = verify_updated_health(
                    &api_client,
                    &from_version,
                    Duration::from_millis(verify_timeout_ms.min(5_000)),
                )
                .await
                {
                    rollback_errors.push(format!("restored stack health check: {}", he.message));
                }
            }
            Ok(out) => {
                rollback_errors.push(format!("restart previous stack: {}", out.stderr.trim()))
            }
            Err(e) => rollback_errors.push(format!("restart previous stack: {e}")),
        }

        if !rollback_errors.is_empty() {
            let backup_hint = created_backup_file
                .as_ref()
                .map(|(_, p)| p.display().to_string())
                .unwrap_or_else(|| "none".to_owned());
            let rb_summary = redactor.redact(&format!(
                "ROLLBACK_FAILED after update error ({}): {}. Manual recovery required; backup preserved at `{backup_hint}`; see `{}`.",
                err.message,
                rollback_errors.join("; "),
                paths.update_log_file().display()
            ));
            let _ = append_line_0600(&paths.update_log_file(), &rb_summary);
            let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &rb_summary);
            return Err(CliError::new(DeployErrorCode::RollbackFailed, rb_summary));
        }

        // Clean up any staged CLI binary on rollback so failed upgrades leave no orphan binary.
        if let Some(staged) = staged_promote_env
            .as_ref()
            .and_then(|e| e.get("BOTSEAT_CLI_UPDATE_SOURCE"))
            .or_else(|| process_env.get("BOTSEAT_CLI_UPDATE_SOURCE"))
        {
            let _ = std::fs::remove_file(staged);
        }

        // Clean rollback succeeded; backups are NEVER deleted on failed update.
        let _ = journal.transition(
            UpdatePhase::Error,
            UpdateJobStatus::Error,
            format!(
                "Update to {target_version} failed and cleanly rolled back to {from_version}. See {} for diagnostics.",
                paths.update_log_file().display()
            ),
        );

        return Err(err);
    }

    // Persist new manifest after health verification succeeds.
    manifest.version = target_version.clone();
    manifest.updated_at = Utc::now().to_rfc3339();
    if let Some(url) = &args.compose_url {
        manifest.compose_url = url.clone();
    }
    manifest.write(&paths.manifest_file())?;

    // Promote staged CLI binary if staged by handoff or earlier `updating-cli` step.
    let effective_promote_env = staged_promote_env.as_ref().or_else(|| {
        process_env
            .contains_key("BOTSEAT_CLI_UPDATE_SOURCE")
            .then_some(process_env)
    });
    if let Some(promote_env) = effective_promote_env {
        journal.transition(
            UpdatePhase::UpdatingCli,
            UpdateJobStatus::Running,
            "Promoting staged BotSeat CLI binary",
        )?;
        maybe_promote_staged_cli(promote_env).inspect_err(|e| {
            let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
        })?;
    }

    // Post-success disk & image maintenance (only after health & CLI promotion succeed).
    let current_images = collect_stack_image_ids(&project, provider.as_ref(), runner);
    let _ = retain_stack_images(
        paths,
        provider.as_ref(),
        runner,
        &current_images,
        &previous_images,
    );
    if resolved.db_mode == DbMode::Embedded {
        let retention_count: usize = file_env
            .get("BOTSEAT_BACKUP_RETENTION_COUNT")
            .and_then(|s| s.parse().ok())
            .unwrap_or(DEFAULT_BACKUP_RETENTION_COUNT);
        let active_name = created_backup_file.as_ref().map(|(n, _)| n.as_str());
        let _ = retain_database_backups(paths, retention_count, active_name);
    }

    journal.transition(
        UpdatePhase::Complete,
        UpdateJobStatus::Complete,
        format!("BotSeat updated from {from_version} to {target_version}"),
    )?;

    let output_lines = if args.json_progress {
        journal.emitted_lines().to_vec()
    } else {
        vec![format!(
            "Updated BotSeat from {from_version} to {target_version} (job {}).",
            journal.state().job_id
        )]
    };

    Ok(UpdateOutcome {
        job_id: journal.state().job_id.clone(),
        from_version,
        target_version,
        attached_existing: false,
        output_lines,
        already_streamed: stream_to_stdout && args.json_progress,
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_native_update_worker(
    paths: &InstallationPaths,
    args: &UpdateArgs,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
    api_client: &ControlApiClient,
    manifest: &mut InstallationManifest,
    file_env: &mut BTreeMap<String, String>,
    redactor: &SensitiveRedactor,
    journal: &mut UpdateJournal,
    repo_eff: &str,
    release_base_override: Option<&str>,
    from_version: &str,
    target_version: &str,
    when_idle: bool,
    staged_promote_env: Option<BTreeMap<String, String>>,
    stream_to_stdout: bool,
) -> CliResult<UpdateOutcome> {
    // Phase: downloading & verifying native `botseat-daemon` (+ optional static Hosted Web UI).
    journal.transition(
        UpdatePhase::Downloading,
        UpdateJobStatus::Running,
        format!("Downloading and verifying native BotSeat {target_version} daemon"),
    )?;

    let (daemon_asset, default_daemon_urls, default_daemon_sig_urls) =
        daemon_binary_release_urls_with_base(repo_eff, target_version, release_base_override);
    let explicit_daemon_url = process_env
        .get("BOTSEAT_DAEMON_UPDATE_URL")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let daemon_urls = match explicit_daemon_url {
        Some(u) => vec![u.to_owned()],
        None => default_daemon_urls,
    };
    let daemon_bytes = download_with_fallback(&daemon_urls, Duration::from_secs(120))
        .await
        .inspect_err(|e| {
            let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
        })?;

    let sums_bytes = match &args.checksum_url {
        Some(u) => download_with_fallback(std::slice::from_ref(u), Duration::from_secs(20))
            .await
            .inspect_err(|e| {
                let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
            })?,
        None if args.allow_unsigned && explicit_daemon_url.is_some() => {
            let digest = crate::release::verify::sha256_hex(&daemon_bytes);
            format!("{digest}  {daemon_asset}\n").into_bytes()
        }
        None => download_with_fallback(
            &checksums_release_urls_with_base(repo_eff, target_version, release_base_override),
            Duration::from_secs(20),
        )
        .await
        .inspect_err(|e| {
            let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
        })?,
    };
    let sums_text = String::from_utf8_lossy(&sums_bytes).into_owned();

    let daemon_sig_bytes = if args.allow_unsigned {
        None
    } else {
        let sig_urls = match &args.signature_url {
            Some(u) => vec![u.clone()],
            None => default_daemon_sig_urls,
        };
        Some(
            download_with_fallback(&sig_urls, Duration::from_secs(20))
                .await
                .inspect_err(|e| {
                    let _ =
                        journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
                })?,
        )
    };

    verify_binary_release(
        &daemon_asset,
        &daemon_bytes,
        &sums_text,
        daemon_sig_bytes.as_deref(),
        repo_eff,
        target_version,
        args.allow_unsigned,
    )
    .inspect_err(|e| {
        let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
    })?;

    // Check minimum 512 MiB free disk space for native binary/web staging + backup.
    let host = detect_host_resources(&paths.root);
    if host.free_disk_bytes < MIN_NATIVE_UPDATE_DISK_BYTES {
        let err = CliError::new(
            DeployErrorCode::DiskSpaceLow,
            format!(
                "At least 512 MiB free disk space is required before updating natively (found {:.2} MiB).",
                host.free_disk_bytes as f64 / (1024.0 * 1024.0)
            ),
        )
        .with_action(
            "free-disk",
            Some("Free at least 512 MiB of disk space and retry.".to_owned()),
        );
        let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &err.message);
        return Err(err);
    }

    ensure_dir_0700(&paths.native_bin_dir())?;
    let daemon_target = paths.native_daemon_bin();
    let daemon_next = paths.native_bin_dir().join(format!(
        "{}.next",
        daemon_target.file_name().unwrap().to_string_lossy()
    ));
    let daemon_prev = paths.native_bin_dir().join(format!(
        "{}.prev",
        daemon_target.file_name().unwrap().to_string_lossy()
    ));

    write_atomic_0600(&daemon_next, &daemon_bytes)?;
    set_executable_permissions(&daemon_next)?;

    // Optional static Hosted Web UI bundle (`botseat-web.tar.gz`) when listed in SHA256SUMS.
    let web_dir = paths.native_web_dir();
    let web_next = paths.runtime_dir().join("web.next");
    let web_prev = paths.runtime_dir().join("web.prev");
    let mut web_staged = false;
    let explicit_web_url = process_env
        .get("BOTSEAT_WEB_UPDATE_URL")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if explicit_web_url.is_some() || sums_contains_asset(&sums_text, WEB_BUNDLE_ASSET_NAME) {
        let (web_asset, default_web_urls, default_web_sig_urls) =
            web_bundle_release_urls_with_base(repo_eff, target_version, release_base_override);
        let web_urls = match explicit_web_url {
            Some(u) => vec![u.to_owned()],
            None => default_web_urls,
        };
        let web_bytes = download_with_fallback(&web_urls, Duration::from_secs(60))
            .await
            .inspect_err(|e| {
                let _ = std::fs::remove_file(&daemon_next);
                let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
            })?;
        let web_sig = if args.allow_unsigned {
            None
        } else {
            Some(
                download_with_fallback(&default_web_sig_urls, Duration::from_secs(20))
                    .await
                    .inspect_err(|e| {
                        let _ = std::fs::remove_file(&daemon_next);
                        let _ = journal.transition(
                            UpdatePhase::Error,
                            UpdateJobStatus::Error,
                            &e.message,
                        );
                    })?,
            )
        };
        verify_binary_release(
            &web_asset,
            &web_bytes,
            &sums_text,
            web_sig.as_deref(),
            repo_eff,
            target_version,
            args.allow_unsigned,
        )
        .inspect_err(|e| {
            let _ = std::fs::remove_file(&daemon_next);
            let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
        })?;
        extract_web_bundle_to_dir(&web_bytes, &web_next).inspect_err(|e| {
            let _ = std::fs::remove_file(&daemon_next);
            let _ = std::fs::remove_dir_all(&web_next);
            let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
        })?;
        web_staged = true;
    }

    // Second `--when-idle` gate right before stopping the native daemon (zero side effects on busy).
    if when_idle && let Err(err) = check_bots_idle(api_client).await {
        let _ = std::fs::remove_file(&daemon_next);
        let _ = std::fs::remove_dir_all(&web_next);
        let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &err.message);
        return Err(err);
    }

    let old_env_raw = std::fs::read(paths.env_file()).ok();
    let old_env_map = file_env.clone();
    let old_manifest = manifest.clone();
    let is_managed_pg = file_env
        .get("BOTSEAT_NATIVE_PG_MANAGED")
        .map(String::as_str)
        == Some("1");

    // Phase: backing-up (host-managed PG17 online `pg_dump`; external DB skipped).
    journal.transition(
        UpdatePhase::BackingUp,
        UpdateJobStatus::Running,
        if is_managed_pg {
            "Creating pre-update native PostgreSQL 17 backup"
        } else {
            "External database mode detected; skipping destructive local pg_dump"
        },
    )?;

    let mut created_backup_file: Option<(String, PathBuf)> = None;
    if is_managed_pg {
        ensure_dir_0700(&paths.backups_dir())?;
        let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
        let short_id = &Uuid::new_v4().to_string()[..8];
        let backup_name =
            format!("postgres-{from_version}-before-{target_version}-{ts}-{short_id}.sql");
        let backup_path = paths.backups_dir().join(&backup_name);

        let dump_bytes =
            backup_native_postgres(paths, file_env, process_env, runner).inspect_err(|e| {
                let _ = std::fs::remove_file(&daemon_next);
                let _ = std::fs::remove_dir_all(&web_next);
                let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
            })?;
        write_atomic_0600(&backup_path, &dump_bytes)?;
        register_upgrade_backup(
            paths,
            &backup_name,
            from_version,
            target_version,
            dump_bytes.len() as u64,
        )?;
        journal.set_backup_path(backup_path.display().to_string());
        created_backup_file = Some((backup_name, backup_path));
    }

    // Phase: restarting native daemon with verified binary + updated `.env`.
    journal.transition(
        UpdatePhase::Restarting,
        UpdateJobStatus::Running,
        format!("Stopping native daemon, promoting BotSeat {target_version}, and restarting"),
    )?;

    let verify_timeout_ms: u64 = process_env
        .get("BOTSEAT_UPDATE_VERIFY_TIMEOUT_MS")
        .and_then(|s| s.parse().ok())
        .unwrap_or(30_000);

    let mut had_previous_managed_daemon = false;
    let mut swapped_web = false;

    let apply_and_verify: CliResult<()> = async {
        stop_native_daemon_only(paths)?;

        if daemon_prev.is_file() {
            let _ = std::fs::remove_file(&daemon_prev);
        }
        if daemon_target.is_file() {
            std::fs::rename(&daemon_target, &daemon_prev)?;
            had_previous_managed_daemon = true;
        }
        std::fs::rename(&daemon_next, &daemon_target)?;
        set_executable_permissions(&daemon_target)?;

        if web_staged {
            if web_prev.exists() {
                let _ = std::fs::remove_dir_all(&web_prev);
            }
            if web_dir.exists() {
                std::fs::rename(&web_dir, &web_prev)?;
            }
            std::fs::rename(&web_next, &web_dir)?;
            swapped_web = true;
        }

        file_env.insert("BOTSEAT_VERSION".to_owned(), target_version.to_owned());
        file_env.remove("BOTSEAT_RELEASE_VERSION");
        write_env_file(&paths.env_file(), file_env)?;

        if is_managed_pg {
            let _ = ensure_native_postgres_ready(paths, file_env, process_env, runner).await?;
        }
        // Strip external `BOTSEAT_DAEMON_BIN` override so the newly promoted managed daemon
        // in `<install_dir>/runtime/bin/botseat-daemon` is guaranteed to run and be health-checked.
        let mut daemon_start_env = process_env.clone();
        daemon_start_env.remove("BOTSEAT_DAEMON_BIN");
        let _ = start_native_daemon(paths, file_env, &daemon_start_env)?;

        journal.transition(
            UpdatePhase::Verifying,
            UpdateJobStatus::Running,
            format!("Verifying native BotSeat {target_version} health endpoint"),
        )?;
        verify_updated_health(
            api_client,
            target_version,
            Duration::from_millis(verify_timeout_ms),
        )
        .await?;
        Ok(())
    }
    .await;

    if let Err(err) = apply_and_verify {
        journal.transition(
            UpdatePhase::RollingBack,
            UpdateJobStatus::Running,
            format!(
                "Native update verification failed ({}); rolling back to {from_version}",
                err.message
            ),
        )?;

        let daemon_logs = read_native_daemon_logs(paths, 200).unwrap_or_default();
        let diag_block = redactor.redact(&format!(
            "=== NATIVE UPDATE ROLLBACK {} -> {} ===\nerror: {}\n--- daemon.log ---\n{}\n",
            from_version, target_version, err.message, daemon_logs
        ));
        let _ = append_line_0600(&paths.update_log_file(), &diag_block);

        let mut rollback_errors: Vec<String> = Vec::new();
        if let Err(e) = stop_native_daemon_only(paths) {
            rollback_errors.push(format!("stop failed native daemon: {e}"));
        }

        if had_previous_managed_daemon {
            if daemon_target.is_file() {
                let _ = std::fs::remove_file(&daemon_target);
            }
            if let Err(e) = std::fs::rename(&daemon_prev, &daemon_target) {
                rollback_errors.push(format!("restore previous botseat-daemon: {e}"));
            } else {
                let _ = set_executable_permissions(&daemon_target);
            }
        } else if daemon_target.is_file() {
            let _ = std::fs::remove_file(&daemon_target);
        }
        let _ = std::fs::remove_file(&daemon_next);

        if swapped_web {
            let _ = std::fs::remove_dir_all(&web_dir);
            if web_prev.exists()
                && let Err(e) = std::fs::rename(&web_prev, &web_dir)
            {
                rollback_errors.push(format!("restore previous web assets: {e}"));
            }
        }
        let _ = std::fs::remove_dir_all(&web_next);

        if let Some(bytes) = old_env_raw
            && let Err(e) = write_atomic_0600(&paths.env_file(), &bytes)
        {
            rollback_errors.push(format!("restore .env: {e}"));
        }
        if let Err(e) = old_manifest.write(&paths.manifest_file()) {
            rollback_errors.push(format!("restore installation.json: {e}"));
        }

        if is_managed_pg && let Some((_, backup_path)) = &created_backup_file {
            match std::fs::read(backup_path) {
                Ok(sql_bytes) => {
                    if let Err(e) =
                        restore_native_postgres(paths, &old_env_map, process_env, sql_bytes, runner)
                    {
                        rollback_errors.push(format!("native PG17 restore: {}", e.message));
                    }
                }
                Err(e) => {
                    rollback_errors.push(format!("read backup {}: {e}", backup_path.display()));
                }
            }
        }

        match start_native_daemon(paths, &old_env_map, process_env) {
            Ok(_) => {
                if let Err(he) = verify_updated_health(
                    api_client,
                    from_version,
                    Duration::from_millis(verify_timeout_ms.min(5_000)),
                )
                .await
                {
                    rollback_errors.push(format!("restored daemon health check: {}", he.message));
                }
            }
            Err(e) => rollback_errors.push(format!("restart previous daemon: {}", e.message)),
        }

        if !rollback_errors.is_empty() {
            let backup_hint = created_backup_file
                .as_ref()
                .map(|(_, p)| p.display().to_string())
                .unwrap_or_else(|| "none".to_owned());
            let rb_summary = redactor.redact(&format!(
                "ROLLBACK_FAILED after native update error ({}): {}. Manual recovery required; backup preserved at `{backup_hint}`; see `{}`.",
                err.message,
                rollback_errors.join("; "),
                paths.update_log_file().display()
            ));
            let _ = append_line_0600(&paths.update_log_file(), &rb_summary);
            let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &rb_summary);
            return Err(CliError::new(DeployErrorCode::RollbackFailed, rb_summary));
        }

        if let Some(staged) = staged_promote_env
            .as_ref()
            .and_then(|e| e.get("BOTSEAT_CLI_UPDATE_SOURCE"))
            .or_else(|| process_env.get("BOTSEAT_CLI_UPDATE_SOURCE"))
        {
            let _ = std::fs::remove_file(staged);
        }

        let _ = journal.transition(
            UpdatePhase::Error,
            UpdateJobStatus::Error,
            format!(
                "Native update to {target_version} failed and cleanly rolled back to {from_version}. See {} for diagnostics.",
                paths.update_log_file().display()
            ),
        );
        return Err(err);
    }

    // Clean up `.prev` artifacts only after new daemon health is verified.
    let _ = std::fs::remove_file(&daemon_prev);
    let _ = std::fs::remove_dir_all(&web_prev);

    manifest.version = target_version.to_owned();
    manifest.updated_at = Utc::now().to_rfc3339();
    manifest.write(&paths.manifest_file())?;

    let effective_promote_env = staged_promote_env.as_ref().or_else(|| {
        process_env
            .contains_key("BOTSEAT_CLI_UPDATE_SOURCE")
            .then_some(process_env)
    });
    if let Some(promote_env) = effective_promote_env {
        journal.transition(
            UpdatePhase::UpdatingCli,
            UpdateJobStatus::Running,
            "Promoting staged BotSeat CLI binary",
        )?;
        maybe_promote_staged_cli(promote_env).inspect_err(|e| {
            let _ = journal.transition(UpdatePhase::Error, UpdateJobStatus::Error, &e.message);
        })?;
    }

    if is_managed_pg {
        let retention_count: usize = file_env
            .get("BOTSEAT_BACKUP_RETENTION_COUNT")
            .and_then(|s| s.parse().ok())
            .unwrap_or(DEFAULT_BACKUP_RETENTION_COUNT);
        let active_name = created_backup_file.as_ref().map(|(n, _)| n.as_str());
        let _ = retain_database_backups(paths, retention_count, active_name);
    }

    journal.transition(
        UpdatePhase::Complete,
        UpdateJobStatus::Complete,
        format!("BotSeat updated natively from {from_version} to {target_version}"),
    )?;

    let output_lines = if args.json_progress {
        journal.emitted_lines().to_vec()
    } else {
        vec![format!(
            "Updated BotSeat natively from {from_version} to {target_version} (job {}).",
            journal.state().job_id
        )]
    };

    Ok(UpdateOutcome {
        job_id: journal.state().job_id.clone(),
        from_version: from_version.to_owned(),
        target_version: target_version.to_owned(),
        attached_existing: false,
        output_lines,
        already_streamed: stream_to_stdout && args.json_progress,
    })
}

async fn check_bots_idle(api_client: &ControlApiClient) -> CliResult<()> {
    let resp = api_client.busy_bots().await?;
    if resp.busy_count > 0 || !resp.busy_bot_ids.is_empty() || !resp.busy_bot_names.is_empty() {
        let message = if !resp.busy_bot_names.is_empty() {
            format_update_busy_message(&resp.busy_bot_names)
        } else {
            format!(
                "Skipping update because {} bot(s) are currently busy (--when-idle).",
                resp.busy_count.max(resp.busy_bot_ids.len() as u64)
            )
        };
        return Err(CliError::busy(message));
    }
    Ok(())
}

/// Strictly verify `/api/v0/health` returns `status == "ready"` AND `release.releaseVersion` matches `expected_version`.
async fn verify_updated_health(
    api_client: &ControlApiClient,
    expected_version: &str,
    timeout: Duration,
) -> CliResult<()> {
    let expected_norm = normalize_version_lenient(expected_version);
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let last_reason = match api_client.health().await {
            Ok(h) => {
                let actual_ver = h
                    .release
                    .as_ref()
                    .and_then(|r| r.release_version.as_deref());
                let actual_norm = actual_ver.map(normalize_version_lenient);
                if h.status.eq_ignore_ascii_case("ready")
                    && actual_norm.as_deref() == Some(expected_norm.as_str())
                {
                    return Ok(());
                }
                format!(
                    "status=`{}`, releaseVersion={:?} (expected Some(`{expected_norm}`))",
                    h.status, actual_ver
                )
            }
            Err(e) => e.message,
        };
        if tokio::time::Instant::now() >= deadline {
            return Err(CliError::new(
                DeployErrorCode::HealthTimeout,
                format!("Timed out verifying BotSeat {expected_version} health: {last_reason}"),
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn collect_stack_image_ids(
    project: &ComposeProject,
    provider: &dyn EngineProvider,
    runner: &dyn CommandRunner,
) -> Vec<String> {
    let Ok(out) = project.run_with_timeout(
        provider,
        runner,
        &["images".to_owned(), "-q".to_owned()],
        Some(TIMEOUT_READONLY_PROBE),
    ) else {
        return Vec::new();
    };
    if !out.success() {
        return Vec::new();
    }
    out.stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}
