//! Non-interactive `botseat bootstrap` (`FP-008`):
//! - Reads owner credentials JSON strictly from non-TTY stdin (max 4,096 bytes, 1,500 ms timeout);
//!   emits structured NDJSON `stage: failed` + `error` events even when stdin validation fails (P1-2)
//! - Streams every NDJSON event (`stage`, `pull-retry`, `log`, `action-required`, `error`, `result`)
//!   immediately with `writeln!` + `flush()` (P1-2)
//! - Handles OS `SIGINT` / `SIGTERM` via `tokio::select!` alongside `BOTSEAT_BOOTSTRAP_CANCEL_FILE`,
//!   rolling back created/modified files & stopping started stack with exit code `130` (P1-3)
//! - Preserves existing 4 secrets & restores prior config on non-fresh failure (P1-4)
//! - Downloads & verifies release Compose via `compose_release_urls` + SHA256SUMS + Sigstore (P1-5)
//! - Aligns username validation strictly to Spec 004 `3..=30` chars (P1-14/15).

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::args::BootstrapArgs;
use crate::commands::CommandContext;
use crate::commands::migrate::start_embedded_pg_maintenance_bridge;
use crate::compose::ComposeProject;
use crate::compose::ports::{
    DEFAULT_VIEWER_PORT_END, DEFAULT_VIEWER_PORT_START, ensure_api_port_available,
    ensure_worker_only_port_available,
};
use crate::config::atomic::{create_exclusive_0600, ensure_dir_0700, write_atomic_0600};
use crate::config::env::{
    REQUIRED_SECRET_KEYS, SandboxProviderKind, SpaceEnvResolver, apply_sandbox_provider_to_env,
    generate_initial_env, read_env_file, resolved_sandbox_provider, write_env_file,
};
use crate::config::manifest::{
    DEFAULT_PROJECT_NAME, DEFAULT_REPOSITORY, DeployState, InstallationManifest,
};
use crate::control_api::ControlApiClient;
use crate::engine::managed::ensure_managed_engine_assets;
use crate::engine::{
    EngineState, default_memory_limits, default_worker_concurrency, detect_host_resources,
    native::{
        ensure_native_daemon_installed, ensure_native_postgres_ready, run_native_owner_credentials,
        start_native_daemon, stop_native_stack,
    },
    resolve_engine_provider_for_sandbox,
};
use crate::errors::{ActionRequired, CliError, CliResult, DeployErrorCode};
use crate::guards::lock::{OperationLockGuard, ensure_no_pending_engine_recovery};
use crate::migrate_source::local::restore_docker_volumes;
use crate::migrate_source::pull::{TargetMigrationDestinations, pull_and_import_outcomego};
use crate::migrate_source::{MigrationPullSummary, MigrationSourceRequest};
use crate::redaction::SensitiveRedactor;
use crate::release::assets::EngineAssetConfig;
use crate::release::image_pull::{
    DEFAULT_IMAGE_MIRRORS, select_fastest_image_prefix, write_compose_image_override,
};
use crate::release::verify::{sha256_hex, verify_compose_release};
use crate::release::{
    checksums_release_urls_with_base, compose_release_urls_with_base, download_with_fallback,
    signature_release_urls_with_base,
};
use crate::update::durable::emit_stdout_line_flushed;

pub const BOOTSTRAP_STDIN_MAX_BYTES: usize = 16 * 1024;
pub const BOOTSTRAP_STDIN_TIMEOUT_MS: u64 = 1500;
const MIN_BOOTSTRAP_RAM_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MIN_BOOTSTRAP_DISK_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const PULL_MAX_ATTEMPTS: u32 = 3;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapStdinPayload {
    pub schema_version: u32,
    #[serde(default)]
    pub owner: Option<BootstrapOwnerInput>,
    #[serde(default)]
    pub migration: Option<MigrationSourceRequest>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BootstrapOwnerInput {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressEvent {
    schema_version: u32,
    ts: String,
    #[serde(rename = "type")]
    event_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    stage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attempt: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retryable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<ActionRequired>,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<serde_json::Value>,
}

struct BootstrapEmitter {
    json_progress: bool,
    stream_stdout: bool,
    redactor: SensitiveRedactor,
    log_file: Option<std::fs::File>,
    output_lines: Vec<String>,
}

impl BootstrapEmitter {
    fn emit_event(&mut self, ev: ProgressEvent) {
        if self.json_progress
            && let Ok(line) = serde_json::to_string(&ev)
        {
            if self.stream_stdout {
                emit_stdout_line_flushed(&line);
            }
            self.output_lines.push(line);
        }
    }

    fn emit_stage(&mut self, stage: &str, status: &str, message: &str) {
        self.emit_stage_progress(stage, status, None, message);
    }

    fn emit_stage_progress(
        &mut self,
        stage: &str,
        status: &str,
        percent: Option<f64>,
        message: &str,
    ) {
        let safe_msg = self.redactor.redact(message);
        self.write_log(&format!("[stage:{stage}:{status}] {safe_msg}"));
        self.emit_event(ProgressEvent {
            schema_version: 1,
            ts: Utc::now().to_rfc3339(),
            event_type: "stage".to_owned(),
            stage: Some(stage.to_owned()),
            status: Some(status.to_owned()),
            percent: percent.map(f64::round),
            attempt: None,
            total: None,
            message: Some(safe_msg),
            code: None,
            retryable: None,
            field: None,
            action: None,
            result: None,
        });
    }

    fn emit_log(&mut self, stage: Option<&str>, message: &str) {
        let safe_msg = self.redactor.redact(message);
        self.write_log(&safe_msg);
        self.emit_event(ProgressEvent {
            schema_version: 1,
            ts: Utc::now().to_rfc3339(),
            event_type: "log".to_owned(),
            stage: stage.map(ToOwned::to_owned),
            status: None,
            percent: None,
            attempt: None,
            total: None,
            message: Some(safe_msg),
            code: None,
            retryable: None,
            field: None,
            action: None,
            result: None,
        });
    }

    fn emit_pull_retry(&mut self, attempt: u32, total: u32, message: &str) {
        let safe_msg = self.redactor.redact(message);
        self.write_log(&format!("[pull-retry {attempt}/{total}] {safe_msg}"));
        self.emit_event(ProgressEvent {
            schema_version: 1,
            ts: Utc::now().to_rfc3339(),
            event_type: "pull-retry".to_owned(),
            stage: Some("pull".to_owned()),
            status: None,
            percent: None,
            attempt: Some(attempt),
            total: Some(total),
            message: Some(safe_msg),
            code: None,
            retryable: None,
            field: None,
            action: None,
            result: None,
        });
    }

    fn emit_action_required(&mut self, action: ActionRequired) {
        self.write_log(&format!("[action-required] {}", action.kind));
        self.emit_event(ProgressEvent {
            schema_version: 1,
            ts: Utc::now().to_rfc3339(),
            event_type: "action-required".to_owned(),
            stage: None,
            status: None,
            percent: None,
            attempt: None,
            total: None,
            message: action.detail.clone(),
            code: None,
            retryable: None,
            field: None,
            action: Some(action),
            result: None,
        });
    }

    fn emit_error(&mut self, stage: &str, err: &CliError) {
        let safe_msg = self.redactor.redact(&err.message);
        if let Some(action) = err.action.as_deref() {
            self.emit_action_required(action.clone());
        }
        self.emit_stage(stage, "failed", &safe_msg);
        self.emit_event(ProgressEvent {
            schema_version: 1,
            ts: Utc::now().to_rfc3339(),
            event_type: "error".to_owned(),
            stage: Some(stage.to_owned()),
            status: None,
            percent: None,
            attempt: None,
            total: None,
            message: Some(safe_msg),
            code: Some(err.code.as_str().to_owned()),
            retryable: Some(err.retryable),
            field: err.field.as_deref().map(ToOwned::to_owned),
            action: err.action.as_deref().cloned(),
            result: None,
        });
    }

    fn emit_result(&mut self, result: serde_json::Value) {
        self.write_log("bootstrap completed successfully");
        self.emit_event(ProgressEvent {
            schema_version: 1,
            ts: Utc::now().to_rfc3339(),
            event_type: "result".to_owned(),
            stage: None,
            status: None,
            percent: None,
            attempt: None,
            total: None,
            message: None,
            code: None,
            retryable: None,
            field: None,
            action: None,
            result: Some(result),
        });
    }

    fn write_log(&mut self, line: &str) {
        if let Some(f) = &mut self.log_file {
            let safe = self.redactor.redact(line);
            let _ = writeln!(f, "{} {}", Utc::now().to_rfc3339(), safe);
        }
    }
}

/// Read and validate `BootstrapStdinPayload` enforcing non-TTY, <= 4,096 bytes,
/// username length `3..=30` (aligned to Spec 004 `owner-credentials`), password >= 8 chars.
pub fn parse_bootstrap_stdin(raw: &[u8], is_tty: bool) -> CliResult<BootstrapStdinPayload> {
    if is_tty {
        return Err(CliError::invalid_input(
            "`botseat bootstrap` requires owner credentials JSON via non-TTY stdin.",
        )
        .with_field("stdin"));
    }
    if raw.len() > BOOTSTRAP_STDIN_MAX_BYTES {
        return Err(CliError::invalid_input(format!(
            "Bootstrap stdin payload exceeds {BOOTSTRAP_STDIN_MAX_BYTES} bytes limit."
        ))
        .with_field("stdin"));
    }
    let payload: BootstrapStdinPayload = serde_json::from_slice(raw).map_err(|e| {
        CliError::invalid_input(format!("Invalid bootstrap stdin JSON: {e}")).with_field("stdin")
    })?;
    if payload.schema_version != 1 {
        return Err(CliError::invalid_input(format!(
            "Unsupported bootstrap schemaVersion {} (expected 1)",
            payload.schema_version
        ))
        .with_field("stdin"));
    }
    if let Some(mig) = &payload.migration {
        mig.validate()?;
    } else {
        let owner = payload.owner.as_ref().ok_or_else(|| {
            CliError::invalid_input("Bootstrap stdin JSON requires `owner` or `migration`.")
                .with_field("owner")
        })?;
        let uname = owner.username.trim();
        if uname.len() < 3 || uname.len() > 30 {
            return Err(CliError::invalid_input(
                "Owner username must be between 3 and 30 characters.",
            )
            .with_field("username"));
        }
        if owner.password.len() < 8 {
            return Err(
                CliError::invalid_input("Owner password must be at least 8 characters.")
                    .with_field("password"),
            );
        }
    }
    Ok(payload)
}

#[cfg(unix)]
struct TerminationSignals {
    sigint: Option<tokio::signal::unix::Signal>,
    sigterm: Option<tokio::signal::unix::Signal>,
}

#[cfg(unix)]
impl TerminationSignals {
    /// Register OS signal handlers UPFRONT before any blocking or async work starts.
    fn register() -> Self {
        use tokio::signal::unix::{SignalKind, signal};
        Self {
            sigint: signal(SignalKind::interrupt()).ok(),
            sigterm: signal(SignalKind::terminate()).ok(),
        }
    }

    async fn recv(&mut self) {
        let sigint = &mut self.sigint;
        let sigterm = &mut self.sigterm;
        tokio::select! {
            _ = async {
                if let Some(s) = sigint {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
            _ = async {
                if let Some(s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
}

#[cfg(not(unix))]
struct TerminationSignals;

#[cfg(not(unix))]
impl TerminationSignals {
    fn register() -> Self {
        Self
    }

    async fn recv(&mut self) {
        let _ = tokio::signal::ctrl_c().await;
    }
}

pub async fn run(ctx: &CommandContext, args: &BootstrapArgs) -> CliResult<String> {
    let mut term_signals = TerminationSignals::register();
    ensure_no_pending_engine_recovery(&ctx.paths)?;
    let _lock = OperationLockGuard::acquire(&ctx.paths, "bootstrap")?;

    let fresh_install = !ctx.paths.is_installed();
    // Snapshot prior config files (P1-4) so non-fresh installs never lose existing secrets or config on error.
    let prior_env_bytes = std::fs::read(ctx.paths.env_file()).ok();
    let prior_compose_bytes = std::fs::read(ctx.paths.compose_file()).ok();
    let prior_manifest_bytes = std::fs::read(ctx.paths.manifest_file()).ok();
    let prior_env_map = read_env_file(&ctx.paths.env_file()).unwrap_or_default();

    let mut redactor = SensitiveRedactor::new();
    redactor.register_env_map(&ctx.env);
    redactor.register_env_map(&prior_env_map);

    let log_file = open_bootstrap_log(&ctx.paths.logs_dir()).ok();
    let mut emitter = BootstrapEmitter {
        json_progress: args.json_progress,
        stream_stdout: ctx.stream_stdout,
        redactor: redactor.clone(),
        log_file,
        output_lines: Vec::new(),
    };

    // P1-2: Stdin read/validation failure MUST still emit NDJSON `stage: failed` + `error` event!
    let payload = match ctx
        .read_stdin_bounded(
            BOOTSTRAP_STDIN_MAX_BYTES,
            Duration::from_millis(BOOTSTRAP_STDIN_TIMEOUT_MS),
        )
        .and_then(|raw| parse_bootstrap_stdin(&raw, ctx.is_tty && ctx.stdin_data.is_none()))
    {
        Ok(p) => p,
        Err(err) => {
            emitter.emit_error("detect", &err);
            return Err(err.with_stage("detect"));
        }
    };
    if let Some(owner) = &payload.owner {
        emitter.redactor.register_secret(&owner.password);
    }
    if let Some(mig) = &payload.migration {
        mig.register_secrets(&mut emitter.redactor);
        if !fresh_install {
            let err = CliError::invalid_input("Choose a new installation directory or connect to the existing service to initialize it.").with_field("installDir");
            emitter.emit_error("detect", &err);
            return Err(err.with_stage("detect"));
        }
    }

    let cancel_file = ctx
        .env
        .get("BOTSEAT_BOOTSTRAP_CANCEL_FILE")
        .filter(|s| !s.trim().is_empty())
        .cloned();

    let mut current_stage = "detect";
    let mut stack_started = false;
    let mut migration_committed = false;
    let publishing = std::cell::Cell::new(false);
    let mut created_files: Vec<std::path::PathBuf> = Vec::new();
    let mut chosen_provider: Option<std::sync::Arc<dyn crate::engine::EngineProvider>> = None;
    let mut active_project_name = DEFAULT_PROJECT_NAME.to_owned();

    let sandbox_provider: SandboxProviderKind = args
        .sandbox
        .map(Into::into)
        .unwrap_or_else(|| resolved_sandbox_provider(&prior_env_map));

    let run_res: CliResult<serde_json::Value> = {
        let work = async {
            // Stage 1: detect
            check_cancel(cancel_file.as_deref())?;
            emitter.emit_stage(
                "detect",
                "started",
                "Detecting host resources, port, and container engine",
            );
            // Guard: never overwrite a local OutcomeGo source directory in-place!
            if let Some(mig) = &payload.migration
                && mig.source_kind == crate::migrate_source::SourceTransportKind::Local
                && let Some(src_dir_raw) = mig
                    .install_dir
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                let src_canon = std::fs::canonicalize(src_dir_raw)
                    .unwrap_or_else(|_| std::path::PathBuf::from(src_dir_raw));
                let dst_canon = std::fs::canonicalize(&ctx.paths.root)
                    .unwrap_or_else(|_| ctx.paths.root.clone());
                if src_canon == dst_canon {
                    return Err(CliError::invalid_input(format!(
                        "Target BotSeat directory `{}` cannot be the same as the source OutcomeGo directory. Choose a separate directory (e.g. `{}-v2`) so the original OutcomeGo installation stays intact.",
                        ctx.paths.root.display(),
                        ctx.paths.root.display()
                    ))
                    .with_field("installDir"));
                }
            }
            let api_port = args.api_port.unwrap_or(8787);
            let defer_port_check = payload.migration.as_ref().is_some_and(|m| {
                m.source_kind == crate::migrate_source::SourceTransportKind::Local
                    && m.stop_source_services
            });
            if !defer_port_check {
                if sandbox_provider.requires_local_computer_container() {
                    ensure_api_port_available(
                        "127.0.0.1",
                        api_port,
                        DEFAULT_VIEWER_PORT_START,
                        DEFAULT_VIEWER_PORT_END,
                    )?;
                } else {
                    ensure_worker_only_port_available("127.0.0.1", api_port)?;
                }
            }

            let existing_manifest =
                InstallationManifest::read_optional(&ctx.paths.manifest_file())?;
            let provider = resolve_engine_provider_for_sandbox(
                args.engine,
                sandbox_provider,
                existing_manifest.as_ref(),
                &ctx.paths,
                api_port,
                ctx.runner.as_ref(),
            )?;
            chosen_provider = Some(provider.clone());

            let host = detect_host_resources(&ctx.paths.root);
            let min_ram = if provider.kind().is_native() {
                1024 * 1024 * 1024
            } else {
                MIN_BOOTSTRAP_RAM_BYTES
            };
            let min_disk = if provider.kind().is_native() {
                1024 * 1024 * 1024
            } else {
                MIN_BOOTSTRAP_DISK_BYTES
            };
            if !args.accept_low_memory && host.memory_bytes < min_ram {
                let min_gib = min_ram / (1024 * 1024 * 1024);
                return Err(CliError::new(
                    DeployErrorCode::MemoryLow,
                    format!(
                        "Host memory is below {min_gib} GiB minimum. Pass `--accept-low-memory` to continue."
                    ),
                )
                .with_action(
                    "confirm-low-memory",
                    Some("Confirm low-memory installation with --accept-low-memory.".to_owned()),
                ));
            }
            if host.free_disk_bytes < min_disk {
                let min_gib = min_disk / (1024 * 1024 * 1024);
                return Err(CliError::new(
                    DeployErrorCode::DiskSpaceLow,
                    format!("Insufficient free disk space (minimum {min_gib} GiB required)."),
                )
                .with_action(
                    "free-disk",
                    Some(format!("Free at least {min_gib} GiB of disk space.")),
                ));
            }

            emitter.emit_stage(
                "detect",
                "completed",
                &format!(
                    "Selected engine `{}` on port {api_port}",
                    provider.kind().as_str()
                ),
            );

            let version = args
                .version
                .clone()
                .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
            let repo = args
                .repository
                .as_deref()
                .or_else(|| {
                    ctx.env
                        .get("BOTSEAT_REPOSITORY")
                        .map(String::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or(DEFAULT_REPOSITORY);
            let release_base_override = args
                .release_base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    ctx.env
                        .get("BOTSEAT_RELEASE_BASE_URL")
                        .map(String::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });

            // Container-free native installation path (`EngineKind::Native`, `Spec 007.2`):
            // Zero Docker, zero Lima VM, zero WSL2, zero compose download or image pull.
            if provider.kind().is_native() {
                current_stage = "engine";
                check_cancel(cancel_file.as_deref())?;
                emitter.emit_stage(
                    "engine",
                    "started",
                    "Preparing container-free native host runtime",
                );
                if sandbox_provider == SandboxProviderKind::OsSandbox {
                    let probe = botseat_os_sandbox::probe_os_sandbox();
                    if !probe.available {
                        return Err(CliError::new(
                            DeployErrorCode::EngineUnavailable,
                            format!(
                                "OS-native sandbox unavailable on this host: {}",
                                probe.detail
                            ),
                        ));
                    }
                }
                let det = provider.ensure_ready(ctx.runner.as_ref())?;
                emitter.emit_stage(
                    "engine",
                    "completed",
                    &format!("Native runtime ready ({:?})", det.detail),
                );

                current_stage = "configure";
                check_cancel(cancel_file.as_deref())?;
                emitter.emit_stage(
                    "configure",
                    "started",
                    "Writing atomic 0600 native configuration files",
                );
                let concurrency = default_worker_concurrency(host.cpu_cores);
                let mut file_env =
                    generate_initial_env(&version, api_port, 0, 0, concurrency, sandbox_provider);
                for (k, v) in &prior_env_map {
                    let keep_secret =
                        REQUIRED_SECRET_KEYS.contains(&k.as_str()) && v.trim().len() >= 32;
                    let keep_extra = !file_env.contains_key(k)
                        && k != "BOTSEAT_SPACE_MODE"
                        && !matches!(
                            k.as_str(),
                            "BOTSEAT_COMPUTER_MEMORY_LIMIT" | "DESKTOP_MEMORY_LIMIT"
                        );
                    if keep_secret || keep_extra {
                        file_env.insert(k.clone(), v.clone());
                    }
                }
                for k in [
                    "BOTSEAT_SERVER_KIND",
                    "BOTSEAT_DB_MODE",
                    "DATABASE_URL",
                    "BOTSEAT_HUB_URL",
                    "BOTSEAT_ENTERPRISE_ID",
                    "BOTSEAT_HUB_INSTANCE_TOKEN",
                    "BOTSEAT_OS_SANDBOX_NETWORK_MODE",
                    "BOTSEAT_OS_SANDBOX_ALLOWED_DOMAINS",
                    "BOTSEAT_OS_SANDBOX_DENY_READ_PATHS",
                ] {
                    if let Some(v) = ctx.env.get(k)
                        && !v.trim().is_empty()
                    {
                        file_env.insert(k.to_owned(), v.trim().to_owned());
                    }
                }
                file_env.insert(
                    "BOTSEAT_OS_SANDBOX_WORKSPACE_ROOT".to_owned(),
                    ctx.paths.native_os_sandbox_root().display().to_string(),
                );
                if ctx
                    .env
                    .get("DATABASE_URL")
                    .is_some_and(|v| !v.trim().is_empty())
                    && ctx
                        .env
                        .get("BOTSEAT_DB_MODE")
                        .is_none_or(|v| v.trim().is_empty())
                {
                    file_env.remove("BOTSEAT_DB_MODE");
                }
                let resolved = SpaceEnvResolver::resolve(&ctx.env, &file_env)?;
                file_env.insert(
                    "BOTSEAT_SERVER_KIND".to_owned(),
                    resolved.server_kind.as_str().to_owned(),
                );
                file_env.insert(
                    "BOTSEAT_DB_MODE".to_owned(),
                    resolved.db_mode.as_str().to_owned(),
                );
                apply_sandbox_provider_to_env(&mut file_env, sandbox_provider);
                emitter.redactor.register_env_map(&file_env);
                emitter.emit_stage(
                    "configure",
                    "completed",
                    "Native configuration prepared with mode 0600",
                );

                // Stage database: ensure native PG17 or external DATABASE_URL is ready.
                current_stage = "database";
                check_cancel(cancel_file.as_deref())?;
                emitter.emit_stage("database", "started", "Preparing PostgreSQL 17 database");
                let native_db_url = ensure_native_postgres_ready(
                    &ctx.paths,
                    &mut file_env,
                    &ctx.env,
                    ctx.runner.as_ref(),
                )
                .await?;
                emitter.redactor.register_env_map(&file_env);
                ensure_dir_0700(&ctx.paths.root)?;
                if payload.migration.is_some() {
                    file_env.insert("BOTSEAT_LEGACY_MIGRATED".to_owned(), "1".to_owned());
                }
                write_env_file(&ctx.paths.env_file(), &file_env)?;
                if fresh_install {
                    created_files.push(ctx.paths.env_file());
                }
                let force_daemon_dl = existing_manifest
                    .as_ref()
                    .is_some_and(|m| m.version != version);
                let mut manifest = existing_manifest.unwrap_or_else(|| {
                    InstallationManifest::new(
                        &version,
                        repo,
                        "native://local",
                        DEFAULT_PROJECT_NAME,
                        provider.kind(),
                    )
                });
                manifest.version = version.clone();
                manifest.updated_at = Utc::now().to_rfc3339();
                manifest.write(&ctx.paths.manifest_file())?;
                if fresh_install {
                    created_files.push(ctx.paths.manifest_file());
                }
                emitter.emit_stage("database", "completed", "PostgreSQL 17 ready");

                // Verify the daemon before committing imported data so startup can be retried.
                let _ = ensure_native_daemon_installed(
                    &ctx.paths,
                    repo,
                    &version,
                    release_base_override,
                    args.allow_unsigned,
                    force_daemon_dl,
                    &ctx.env,
                )
                .await?;

                // Optional OutcomeGo migration stage before daemon startup.
                let mut migration_summary: Option<MigrationPullSummary> = None;
                if let Some(mig_req) = &payload.migration {
                    current_stage = "import_db";
                    check_cancel(cancel_file.as_deref())?;
                    let target_secret = file_env
                        .get("BOTSEAT_AUTH_SECRET")
                        .cloned()
                        .unwrap_or_default()
                        .into_bytes();
                    let destinations = TargetMigrationDestinations {
                        target_database_url: native_db_url.clone(),
                        target_auth_secret: target_secret,
                        target_asset_root: ctx.paths.native_assets_dir(),
                        target_workspace_root: Some(ctx.paths.native_os_sandbox_root()),
                        target_agent_data_root: Some(
                            ctx.paths.native_data_dir().join("agent-data"),
                        ),
                    };
                    let mut mig_redactor = emitter.redactor.clone();
                    let pull_res = pull_and_import_outcomego(
                        mig_req,
                        &ctx.env,
                        &destinations,
                        &mut mig_redactor,
                        |stage, status, percent, msg| {
                            if stage == "import_db" {
                                publishing.set(true);
                            }
                            emitter.emit_stage_progress(stage, status, percent, msg);
                        },
                        |owner| {
                            manifest.owner_username = Some(owner.to_owned());
                            manifest.write(&ctx.paths.manifest_file())?;
                            Ok(None)
                        },
                    )
                    .await;
                    emitter.redactor = mig_redactor;
                    let summary = pull_res?;
                    migration_committed = true;
                    publishing.set(false);
                    migration_summary = Some(summary);
                }

                // Launch the verified daemon.
                current_stage = "start";
                check_cancel(cancel_file.as_deref())?;
                emitter.emit_stage(
                    "start",
                    "started",
                    &format!(
                        "Starting native botseat-daemon (sandbox={})",
                        sandbox_provider.as_str()
                    ),
                );
                let _pid = start_native_daemon(&ctx.paths, &file_env, &ctx.env)?;
                stack_started = true;
                emitter.emit_stage("start", "completed", "Native botseat-daemon started");

                // Stage health
                current_stage = "health";
                check_cancel(cancel_file.as_deref())?;
                emitter.emit_stage("health", "started", "Waiting for /api/v0/health readiness");
                let token = file_env
                    .get("BOTSEAT_CONTROL_TOKEN")
                    .cloned()
                    .unwrap_or_default();
                let client = match &ctx.control_base_url_override {
                    Some(u) => ControlApiClient::with_base_url(u, token, Duration::from_secs(5))?,
                    None => ControlApiClient::new(api_port, token, Duration::from_secs(5))?,
                };
                let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
                loop {
                    check_cancel(cancel_file.as_deref())?;
                    if let Ok(h) = client.health().await
                        && h.status.eq_ignore_ascii_case("ready")
                    {
                        break;
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(CliError::new(
                            DeployErrorCode::HealthTimeout,
                            "Timed out waiting for native BotSeat /api/v0/health to become ready.",
                        ));
                    }
                    tokio::time::sleep(Duration::from_millis(150)).await;
                }
                emitter.emit_stage("health", "completed", "Service health ready");

                // Stage owner: preserve migrated owner account when migrating, otherwise create new owner.
                current_stage = "owner";
                check_cancel(cancel_file.as_deref())?;
                let resolved_username = if let Some(summary) = &migration_summary {
                    emitter.emit_stage(
                        "owner",
                        "completed",
                        "Preserved migrated OutcomeGo owner account",
                    );
                    summary
                        .owner_username
                        .clone()
                        .unwrap_or_else(|| "owner".to_owned())
                } else {
                    let owner_in = payload.owner.as_ref().expect("validated");
                    emitter.emit_stage(
                        "owner",
                        "started",
                        "Configuring initial owner credentials via native daemon stdin",
                    );
                    let owner_stdin = serde_json::json!({
                        "operation": "setup",
                        "username": owner_in.username.trim(),
                        "password": owner_in.password,
                    });
                    let owner_out = run_native_owner_credentials(
                        &ctx.paths,
                        &file_env,
                        &ctx.env,
                        serde_json::to_vec(&owner_stdin)?,
                        ctx.runner.as_ref(),
                    )?;
                    if !owner_out.success() {
                        return Err(CliError::new(
                            DeployErrorCode::OwnerCreateFailed,
                            format!(
                                "Failed to create owner account: {}",
                                emitter.redactor.redact(owner_out.stderr.trim())
                            ),
                        ));
                    }
                    emitter.emit_stage("owner", "completed", "Owner account configured");
                    owner_in.username.trim().to_owned()
                };

                manifest.owner_username = Some(resolved_username.clone());
                manifest.updated_at = Utc::now().to_rfc3339();
                manifest.write(&ctx.paths.manifest_file())?;
                let _ = crate::commands::autostart::apply_native_autostart(ctx, true);
                crate::update::agent::install_update_agent_service(
                    &ctx.paths,
                    &ctx.env,
                    ctx.runner.as_ref(),
                    ctx.manage_os_services,
                );
                DeployState::remove_if_exists(&ctx.paths.deploy_state_file());

                return Ok(serde_json::json!({
                    "url": format!("http://127.0.0.1:{api_port}"),
                    "username": resolved_username,
                    "directory": ctx.paths.root.display().to_string(),
                    "engine": provider.kind().as_str(),
                    "sandboxProvider": sandbox_provider.as_str(),
                    "version": version,
                    "migrated": migration_summary.is_some(),
                    "migrationSummary": migration_summary,
                }));
            }

            // Stage 2: engine (container path)
            current_stage = "engine";
            check_cancel(cancel_file.as_deref())?;
            if provider.kind().is_managed() {
                emitter.emit_stage(
                    "engine",
                    "started",
                    "Ensuring managed container engine is ready",
                );
                if (ctx.runner.supports_detached_worker() || release_base_override.is_some())
                    && provider
                        .detect(ctx.runner.as_ref())
                        .is_ok_and(|d| d.state == EngineState::NeedsSetup)
                {
                    emitter.emit_log(
                        Some("engine"),
                        "Downloading and verifying managed container engine assets",
                    );
                    let asset_cfg = EngineAssetConfig::from_inputs(
                        Some(repo),
                        Some(&version),
                        release_base_override,
                        &ctx.env,
                        args.allow_unsigned,
                    );
                    ensure_managed_engine_assets(provider.kind(), &ctx.paths, &asset_cfg).await?;
                }
                let det = provider.ensure_ready(ctx.runner.as_ref())?;
                emitter.emit_stage(
                    "engine",
                    "completed",
                    &format!("Managed engine ready (docker={:?})", det.docker_version),
                );
            } else {
                let det = provider.ensure_ready(ctx.runner.as_ref())?;
                emitter.emit_stage(
                    "engine",
                    "skipped",
                    &format!("Using external Docker engine {:?}", det.docker_version),
                );
            }

            // Stage 3: release (P1-5: always download & verify via compose_release_urls + SHA256SUMS + Sigstore)
            current_stage = "release";
            check_cancel(cancel_file.as_deref())?;
            emitter.emit_stage(
                "release",
                "started",
                "Fetching and verifying dual-container Compose release",
            );

            let compose_urls = match &args.compose_url {
                Some(u) => vec![u.clone()],
                None => compose_release_urls_with_base(repo, &version, release_base_override),
            };
            emitter.emit_log(
                Some("release"),
                &format!("Downloading compose from {}", compose_urls[0]),
            );
            let compose_bytes =
                download_with_fallback(&compose_urls, Duration::from_secs(30)).await?;

            let sums_text = match &args.checksum_url {
                Some(cu) => String::from_utf8_lossy(
                    &download_with_fallback(std::slice::from_ref(cu), Duration::from_secs(20))
                        .await?,
                )
                .into_owned(),
                None if args.allow_unsigned && args.compose_url.is_some() => {
                    format!("{}  compose.yaml\n", sha256_hex(&compose_bytes))
                }
                None => String::from_utf8_lossy(
                    &download_with_fallback(
                        &checksums_release_urls_with_base(repo, &version, release_base_override),
                        Duration::from_secs(20),
                    )
                    .await?,
                )
                .into_owned(),
            };

            let sig_bytes = if args.allow_unsigned {
                None
            } else {
                let sig_urls = match &args.signature_url {
                    Some(su) => vec![su.clone()],
                    None => signature_release_urls_with_base(repo, &version, release_base_override),
                };
                Some(download_with_fallback(&sig_urls, Duration::from_secs(20)).await?)
            };

            verify_compose_release(
                &compose_bytes,
                &sums_text,
                sig_bytes.as_deref(),
                repo,
                &version,
                args.allow_unsigned,
            )?;
            let compose_yaml = String::from_utf8_lossy(&compose_bytes).into_owned();
            emitter.emit_stage(
                "release",
                "completed",
                &format!("Verified BotSeat {version} compose definition"),
            );

            // Stage 4: configure (P1-4: preserve existing 4 secrets & settings if re-bootstrapping!)
            current_stage = "configure";
            check_cancel(cancel_file.as_deref())?;
            emitter.emit_stage(
                "configure",
                "started",
                "Writing atomic 0600 configuration files",
            );
            let (comp_mem, desk_mem) = if sandbox_provider.requires_local_computer_container() {
                default_memory_limits(host.memory_bytes)
            } else {
                (0, 0)
            };
            let concurrency = default_worker_concurrency(host.cpu_cores);
            let mut file_env = generate_initial_env(
                &version,
                api_port,
                comp_mem,
                desk_mem,
                concurrency,
                sandbox_provider,
            );
            // Preserve any existing valid secrets & user overrides from existing `.env`.
            for (k, v) in &prior_env_map {
                let keep_secret =
                    REQUIRED_SECRET_KEYS.contains(&k.as_str()) && v.trim().len() >= 32;
                let skip_computer_mem = !sandbox_provider.requires_local_computer_container()
                    && matches!(
                        k.as_str(),
                        "BOTSEAT_COMPUTER_MEMORY_LIMIT" | "DESKTOP_MEMORY_LIMIT"
                    );
                let keep_extra =
                    !file_env.contains_key(k) && k != "BOTSEAT_SPACE_MODE" && !skip_computer_mem;
                if keep_secret || keep_extra {
                    file_env.insert(k.clone(), v.clone());
                }
            }
            for k in [
                "BOTSEAT_SERVER_KIND",
                "BOTSEAT_DB_MODE",
                "DATABASE_URL",
                "BOTSEAT_HUB_URL",
                "BOTSEAT_ENTERPRISE_ID",
                "BOTSEAT_HUB_INSTANCE_TOKEN",
            ] {
                if let Some(v) = ctx.env.get(k)
                    && !v.trim().is_empty()
                {
                    file_env.insert(k.to_owned(), v.trim().to_owned());
                }
            }
            let resolved = SpaceEnvResolver::resolve(&ctx.env, &file_env)?;
            file_env.insert(
                "BOTSEAT_SERVER_KIND".to_owned(),
                resolved.server_kind.as_str().to_owned(),
            );
            file_env.insert(
                "BOTSEAT_DB_MODE".to_owned(),
                resolved.db_mode.as_str().to_owned(),
            );
            apply_sandbox_provider_to_env(&mut file_env, sandbox_provider);
            emitter.redactor.register_env_map(&file_env);

            ensure_dir_0700(&ctx.paths.root)?;
            write_atomic_0600(&ctx.paths.compose_file(), compose_yaml.as_bytes())?;
            if fresh_install {
                created_files.push(ctx.paths.compose_file());
            }
            if payload.migration.is_some() {
                file_env.insert("BOTSEAT_LEGACY_MIGRATED".to_owned(), "1".to_owned());
            }
            write_env_file(&ctx.paths.env_file(), &file_env)?;
            if fresh_install {
                created_files.push(ctx.paths.env_file());
            }

            // Avoid Docker volume collisions with a local OutcomeGo source sharing the same Compose project name.
            let target_project_name = match (&existing_manifest, &payload.migration) {
                (None, Some(mig))
                    if mig.source_kind == crate::migrate_source::SourceTransportKind::Local
                        && mig
                            .compose_project
                            .as_deref()
                            .is_some_and(|p| p == DEFAULT_PROJECT_NAME) =>
                {
                    format!("{DEFAULT_PROJECT_NAME}-v2")
                }
                (Some(m), _) => m.effective_project_name().to_owned(),
                _ => DEFAULT_PROJECT_NAME.to_owned(),
            };
            active_project_name = target_project_name.clone();

            let mut manifest = existing_manifest.unwrap_or_else(|| {
                InstallationManifest::new(
                    &version,
                    repo,
                    compose_urls[0].clone(),
                    &target_project_name,
                    provider.kind(),
                )
            });
            manifest.version = version.clone();
            manifest.updated_at = Utc::now().to_rfc3339();
            manifest.write(&ctx.paths.manifest_file())?;
            if fresh_install {
                created_files.push(ctx.paths.manifest_file());
            }
            emitter.emit_stage(
                "configure",
                "completed",
                "Configuration written with mode 0600",
            );

            // Stage 5: pull (with managed-engine multi-mirror probe + retry emitting `pull-retry`)
            current_stage = "pull";
            check_cancel(cancel_file.as_deref())?;
            let pull_msg = if sandbox_provider.requires_local_computer_container() {
                "Pulling dual-container images (worker + computer)".to_owned()
            } else {
                format!(
                    "Pulling single-container worker image (sandbox={})",
                    sandbox_provider.as_str()
                )
            };
            emitter.emit_stage("pull", "started", &pull_msg);
            let project = ComposeProject::from_installation(&ctx.paths, &manifest);
            project.check_no_legacy_volume_conflict(
                provider.as_ref(),
                ctx.runner.as_ref(),
                &resolved,
            )?;

            let mut extra_pull_files = Vec::new();
            let mut auto_mirror_override: Option<std::path::PathBuf> = None;
            if provider.kind().is_managed() && compose_yaml.contains("ghcr.io/jingyi0605") {
                let fastest =
                    select_fastest_image_prefix(DEFAULT_IMAGE_MIRRORS, Duration::from_secs(3))
                        .await;
                if fastest != DEFAULT_IMAGE_MIRRORS[0]
                    && let Ok(ov_path) =
                        write_compose_image_override(&ctx.paths, &compose_bytes, &fastest, &version)
                {
                    extra_pull_files.push(ov_path.display().to_string());
                    auto_mirror_override = Some(ov_path);
                }
            }

            let mut pull_ok = false;
            let mut last_pull_err = String::new();
            for attempt in 1..=PULL_MAX_ATTEMPTS {
                check_cancel(cancel_file.as_deref())?;
                let proj_c = project.clone();
                let prov_c = provider.clone();
                let runner_c = ctx.runner.clone();
                let extra_c = extra_pull_files.clone();
                let pull_out = tokio::task::spawn_blocking(move || {
                    proj_c.pull(prov_c.as_ref(), runner_c.as_ref(), &extra_c)
                })
                .await
                .map_err(|e| CliError::unknown(format!("Pull task panicked: {e}")))??;
                if pull_out.success() {
                    pull_ok = true;
                    break;
                }
                last_pull_err = pull_out.stderr.trim().to_owned();
                if let Some(ov_path) = auto_mirror_override.take() {
                    let _ = std::fs::remove_file(&ov_path);
                    extra_pull_files.clear();
                }
                if attempt < PULL_MAX_ATTEMPTS {
                    emitter.emit_pull_retry(
                        attempt,
                        PULL_MAX_ATTEMPTS,
                        &format!("Image pull failed, retrying: {last_pull_err}"),
                    );
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
            if !pull_ok {
                return Err(CliError::new(
                    DeployErrorCode::ImagePullFailed,
                    format!("Failed to pull BotSeat images: {last_pull_err}"),
                ));
            }
            emitter.emit_stage("pull", "completed", "Images ready");

            // Optional OutcomeGo migration stage (Docker target): bridge fresh `botseat_worker_pg`,
            // import DB, and push restored assets/workspace/agent-data into target Docker volumes.
            let mut migration_summary: Option<MigrationPullSummary> = None;
            if let Some(mig_req) = &payload.migration {
                current_stage = "import_db";
                check_cancel(cancel_file.as_deref())?;
                let pg_guard = start_embedded_pg_maintenance_bridge(ctx).await?;
                let stage_restore = tempfile::tempdir()?;
                let stage_assets_dst = stage_restore.path().join("assets");
                let stage_ws_dst = stage_restore.path().join("workspace");
                let stage_ad_dst = stage_restore.path().join("agent-data");
                let target_secret = file_env
                    .get("BOTSEAT_AUTH_SECRET")
                    .cloned()
                    .unwrap_or_default()
                    .into_bytes();
                let destinations = TargetMigrationDestinations {
                    target_database_url: pg_guard.database_url.clone(),
                    target_auth_secret: target_secret,
                    target_asset_root: stage_assets_dst.clone(),
                    target_workspace_root: Some(stage_ws_dst.clone()),
                    target_agent_data_root: Some(stage_ad_dst.clone()),
                };
                let mut mig_redactor = emitter.redactor.clone();
                let pull_res = pull_and_import_outcomego(
                    mig_req,
                    &ctx.env,
                    &destinations,
                    &mut mig_redactor,
                    |stage, status, percent, msg| {
                        if stage == "import_db" {
                            publishing.set(true);
                        }
                        emitter.emit_stage_progress(stage, status, percent, msg);
                    },
                    |owner| {
                        manifest.owner_username = Some(owner.to_owned());
                        manifest.write(&ctx.paths.manifest_file())?;
                        restore_docker_volumes(
                            provider.as_ref(),
                            ctx.runner.as_ref(),
                            stage_restore.path(),
                            manifest.effective_project_name(),
                        )
                    },
                )
                .await;
                emitter.redactor = mig_redactor;
                let summary = pull_res?;
                migration_committed = true;
                publishing.set(false);
                drop(pg_guard);
                migration_summary = Some(summary);
            }

            // Stage 6: start
            current_stage = "start";
            check_cancel(cancel_file.as_deref())?;
            let start_msg = if sandbox_provider.requires_local_computer_container() {
                "Starting dual-container stack (worker + computer)".to_owned()
            } else {
                format!(
                    "Starting single-container worker stack (sandbox={})",
                    sandbox_provider.as_str()
                )
            };
            emitter.emit_stage("start", "started", &start_msg);
            let proj_up = project.clone();
            let prov_up = provider.clone();
            let runner_up = ctx.runner.clone();
            let up_out = tokio::task::spawn_blocking(move || {
                proj_up.up(prov_up.as_ref(), runner_up.as_ref())
            })
            .await
            .map_err(|e| CliError::unknown(format!("Start task panicked: {e}")))??;
            if !up_out.success() {
                return Err(CliError::new(
                    DeployErrorCode::StackStartFailed,
                    format!("Failed to start stack: {}", up_out.stderr.trim()),
                ));
            }
            stack_started = true;
            let started_msg = if sandbox_provider.requires_local_computer_container() {
                "Dual-container stack started"
            } else {
                "Single-container worker stack started"
            };
            emitter.emit_stage("start", "completed", started_msg);

            // Stage 7: health
            current_stage = "health";
            check_cancel(cancel_file.as_deref())?;
            emitter.emit_stage("health", "started", "Waiting for /api/v0/health readiness");
            let token = file_env
                .get("BOTSEAT_CONTROL_TOKEN")
                .cloned()
                .unwrap_or_default();
            let client = match &ctx.control_base_url_override {
                Some(u) => ControlApiClient::with_base_url(u, token, Duration::from_secs(5))?,
                None => ControlApiClient::new(api_port, token, Duration::from_secs(5))?,
            };
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            loop {
                check_cancel(cancel_file.as_deref())?;
                if let Ok(h) = client.health().await
                    && h.status.eq_ignore_ascii_case("ready")
                {
                    break;
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(CliError::new(
                        DeployErrorCode::HealthTimeout,
                        "Timed out waiting for BotSeat /api/v0/health to become ready.",
                    ));
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            emitter.emit_stage("health", "completed", "Service health ready");

            // Stage 8: owner (preserve migrated owner account or inject new credentials via worker stdin)
            current_stage = "owner";
            check_cancel(cancel_file.as_deref())?;
            let resolved_username = if let Some(summary) = &migration_summary {
                emitter.emit_stage(
                    "owner",
                    "completed",
                    "Preserved migrated OutcomeGo owner account",
                );
                summary
                    .owner_username
                    .clone()
                    .unwrap_or_else(|| "owner".to_owned())
            } else {
                let owner_in = payload.owner.as_ref().expect("validated");
                emitter.emit_stage(
                    "owner",
                    "started",
                    "Configuring initial owner credentials via worker stdin",
                );
                let owner_stdin = serde_json::json!({
                    "operation": "setup",
                    "username": owner_in.username.trim(),
                    "password": owner_in.password,
                });
                let mut exec_spec = provider
                    .compose_command(
                        &ctx.paths,
                        manifest.effective_project_name(),
                        &project.compose_files(),
                        &[
                            "exec".to_owned(),
                            "--no-TTY".to_owned(),
                            "worker".to_owned(),
                            "botseat-daemon".to_owned(),
                            "owner-credentials".to_owned(),
                        ],
                    )
                    .timeout(Some(Duration::from_secs(30)));
                exec_spec.stdin = Some(serde_json::to_vec(&owner_stdin)?);
                let owner_out = ctx.runner.run(&exec_spec)?;
                if !owner_out.success() {
                    return Err(CliError::new(
                        DeployErrorCode::OwnerCreateFailed,
                        format!(
                            "Failed to create owner account: {}",
                            emitter.redactor.redact(owner_out.stderr.trim())
                        ),
                    ));
                }
                emitter.emit_stage("owner", "completed", "Owner account configured");
                owner_in.username.trim().to_owned()
            };

            manifest.owner_username = Some(resolved_username.clone());
            manifest.updated_at = Utc::now().to_rfc3339();
            manifest.write(&ctx.paths.manifest_file())?;
            crate::update::agent::install_update_agent_service(
                &ctx.paths,
                &ctx.env,
                ctx.runner.as_ref(),
                ctx.manage_os_services,
            );
            DeployState::remove_if_exists(&ctx.paths.deploy_state_file());

            Ok(serde_json::json!({
                "url": format!("http://127.0.0.1:{api_port}"),
                "username": resolved_username,
                "directory": ctx.paths.root.display().to_string(),
                "engine": provider.kind().as_str(),
                "sandboxProvider": sandbox_provider.as_str(),
                "version": version,
                "migrated": migration_summary.is_some(),
                "migrationSummary": migration_summary,
            }))
        };

        tokio::pin!(work);
        tokio::select! {
            res = &mut work => res,
            _ = term_signals.recv() => {
                if publishing.get() {
                    // Do not drop the publication guards while PostgreSQL is committing.
                    work.await
                } else {
                    Err(CliError::cancelled("Bootstrap cancelled by termination signal (SIGINT/SIGTERM)."))
                }
            }
        }
    };

    match run_res {
        Ok(result) => {
            let uname = result
                .get("username")
                .and_then(|v| v.as_str())
                .unwrap_or("owner")
                .to_owned();
            emitter.emit_result(result);
            if args.json_progress {
                if ctx.stream_stdout {
                    Ok(String::new())
                } else {
                    Ok(emitter.output_lines.join("\n"))
                }
            } else {
                Ok(format!("BotSeat bootstrap complete for user `{uname}`."))
            }
        }
        Err(mut err) => {
            if migration_committed {
                err.message = format!(
                    "Migration committed. Keep the installation and retry startup with botseat --dir {:?} start. {}",
                    ctx.paths.root, err.message
                );
                emitter.emit_error(current_stage, &err);
                return Err(err.with_stage(current_stage));
            }
            // Roll back cleanly: stop any started stack, delete fresh files or restore prior config!
            if stack_started && let Some(prov) = &chosen_provider {
                if prov.kind().is_native() {
                    let _ = stop_native_stack(
                        &ctx.paths,
                        &std::collections::BTreeMap::new(),
                        &ctx.env,
                        ctx.runner.as_ref(),
                    );
                } else {
                    let proj = ComposeProject::new(ctx.paths.clone(), active_project_name);
                    let _ = proj.down(prov.as_ref(), ctx.runner.as_ref(), false);
                }
            }
            if fresh_install {
                for f in created_files {
                    let _ = std::fs::remove_file(f);
                }
            } else {
                if let Some(b) = prior_env_bytes {
                    let _ = write_atomic_0600(&ctx.paths.env_file(), &b);
                }
                if let Some(b) = prior_compose_bytes {
                    let _ = write_atomic_0600(&ctx.paths.compose_file(), &b);
                }
                if let Some(b) = prior_manifest_bytes {
                    let _ = write_atomic_0600(&ctx.paths.manifest_file(), &b);
                }
            }
            emitter.emit_error(current_stage, &err);
            Err(err.with_stage(current_stage))
        }
    }
}

fn check_cancel(cancel_file: Option<&str>) -> CliResult<()> {
    if let Some(path) = cancel_file
        && Path::new(path).exists()
    {
        return Err(CliError::cancelled("Bootstrap cancelled via cancel file."));
    }
    Ok(())
}

fn open_bootstrap_log(logs_dir: &Path) -> CliResult<std::fs::File> {
    ensure_dir_0700(logs_dir)?;
    if let Ok(entries) = std::fs::read_dir(logs_dir) {
        let mut logs: Vec<std::path::PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("bootstrap-") && n.ends_with(".log"))
            })
            .collect();
        logs.sort();
        while logs.len() >= 5 {
            let oldest = logs.remove(0);
            let _ = std::fs::remove_file(oldest);
        }
    }
    let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
    let short = &Uuid::new_v4().to_string()[..8];
    create_exclusive_0600(&logs_dir.join(format!("bootstrap-{ts}-{short}.log")))
}
