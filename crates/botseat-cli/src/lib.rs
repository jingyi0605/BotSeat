//! BotSeat single-static-binary CLI and dual-container orchestration library (`Spec 003`).

pub mod args;
pub mod commands;
pub mod compose;
pub mod config;
pub mod control_api;
pub mod engine;
pub mod errors;
pub mod guards;
pub mod i18n;
pub mod maintenance;
pub mod migrate_source;
pub mod network;
pub mod process;
pub mod redaction;
pub mod release;
pub mod update;

use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::sync::Arc;

use crate::args::{EngineSelector, ParsedOutcome, parse_args};
use crate::commands::{CommandContext, dispatch};
use crate::config::atomic::is_symlink_free;
use crate::config::manifest::InstallationManifest;
use crate::config::paths::InstallationPaths;
use crate::engine::{EngineState, resolve_engine_provider};
use crate::errors::{CliError, CliResult, DeployErrorCode, EXIT_OK};
use crate::process::{CommandRunner, SystemCommandRunner};
use crate::redaction::SensitiveRedactor;

/// Captured result of running the CLI programmatically (used by `main` and integration tests).
#[derive(Debug, Clone)]
pub struct CliExecution {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Validate desktop CLI prepare handshake (`BOTSEAT_DESKTOP_CLI_PREPARE=1`, P1-11):
/// checks target installation directory legality & local container engine availability/ownership.
fn handle_desktop_prepare(
    dir: Option<&std::path::Path>,
    env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
) -> CliResult<String> {
    let paths = InstallationPaths::resolve(dir, env)?;
    if paths.root.exists() && !is_symlink_free(&paths.root) {
        return Err(CliError::invalid_input(format!(
            "Target directory {} contains an unsafe symlink.",
            paths.root.display()
        )));
    }
    let manifest = InstallationManifest::read_optional(&paths.manifest_file())?;
    let provider =
        resolve_engine_provider(EngineSelector::Auto, manifest.as_ref(), &paths, runner)?;
    let det = provider.detect(runner)?;
    if det.state != EngineState::Ready {
        return Err(CliError::new(
            DeployErrorCode::EngineUnavailable,
            det.detail.unwrap_or_else(|| {
                format!(
                    "Local container engine `{}` is unavailable (state: {}).",
                    det.kind.as_str(),
                    det.state.as_str()
                )
            }),
        ));
    }

    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "botseat".to_owned());
    let payload = serde_json::json!({
        "executable": exe,
        "version": env!("CARGO_PKG_VERSION"),
        "directory": paths.root.display().to_string(),
        "engine": det.kind.as_str(),
        "engineState": det.state.as_str(),
    });
    Ok(payload.to_string())
}

/// Fast synchronous entry for CLI invocations:
/// Handles `--version`, `--help`, argument errors, `--password` rejection, and typo suggestions
/// WITHOUT starting a Tokio runtime (achieving < 5 ms cold start).
pub fn run_cli_sync(
    argv: &[String],
    env: BTreeMap<String, String>,
    runner: Arc<dyn CommandRunner>,
    stdin_data: Option<Vec<u8>>,
    is_tty: Option<bool>,
    control_base_url_override: Option<String>,
    stream_stdout: bool,
) -> CliExecution {
    let mut redactor = SensitiveRedactor::new();
    redactor.register_env_map(&env);

    match parse_args(argv, &env) {
        Ok(ParsedOutcome::PrintAndExitZero(text)) => CliExecution {
            exit_code: EXIT_OK,
            stdout: text,
            stderr: String::new(),
        },
        Ok(ParsedOutcome::DesktopPrepare { dir, language: _ }) => {
            match handle_desktop_prepare(dir.as_deref(), &env, runner.as_ref()) {
                Ok(out) => CliExecution {
                    exit_code: EXIT_OK,
                    stdout: out,
                    stderr: String::new(),
                },
                Err(err) => CliExecution {
                    exit_code: err.exit_code(),
                    stdout: String::new(),
                    stderr: format!("✗ {}", redactor.redact(&err.message)),
                },
            }
        }
        Ok(ParsedOutcome::Execute {
            dir,
            language,
            command,
        }) => {
            let paths = match InstallationPaths::resolve(dir.as_deref(), &env) {
                Ok(p) => p,
                Err(err) => {
                    return CliExecution {
                        exit_code: err.exit_code(),
                        stdout: String::new(),
                        stderr: format!("✗ {}", redactor.redact(&err.message)),
                    };
                }
            };
            let manage_os_services = runner.supports_detached_worker();
            let ctx = CommandContext {
                paths,
                language,
                env,
                runner,
                stdin_data,
                is_tty: is_tty.unwrap_or_else(|| std::io::stdin().is_terminal()),
                control_base_url_override,
                stream_stdout,
                manage_os_services,
            };

            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(r) => r,
                Err(e) => {
                    return CliExecution {
                        exit_code: 1,
                        stdout: String::new(),
                        stderr: format!("✗ Failed to initialize async runtime: {e}"),
                    };
                }
            };

            match rt.block_on(dispatch(&ctx, command.as_ref())) {
                Ok(out) => CliExecution {
                    exit_code: EXIT_OK,
                    stdout: out,
                    stderr: String::new(),
                },
                Err(err) => CliExecution {
                    exit_code: err.exit_code(),
                    stdout: String::new(),
                    stderr: format!("✗ {}", redactor.redact(&err.message)),
                },
            }
        }
        Err(err) => CliExecution {
            exit_code: err.exit_code(),
            stdout: String::new(),
            stderr: format!("✗ {}", redactor.redact(&err.message)),
        },
    }
}

/// Async entry for tests already running inside a Tokio runtime.
pub async fn run_cli_async(
    argv: &[String],
    env: BTreeMap<String, String>,
    runner: Arc<dyn CommandRunner>,
    stdin_data: Option<Vec<u8>>,
    is_tty: bool,
    control_base_url_override: Option<String>,
) -> CliResult<String> {
    match parse_args(argv, &env)? {
        ParsedOutcome::PrintAndExitZero(text) => Ok(text),
        ParsedOutcome::DesktopPrepare { dir, .. } => {
            handle_desktop_prepare(dir.as_deref(), &env, runner.as_ref())
        }
        ParsedOutcome::Execute {
            dir,
            language,
            command,
        } => {
            let paths = InstallationPaths::resolve(dir.as_deref(), &env)?;
            let ctx = CommandContext {
                paths,
                language,
                env,
                runner,
                stdin_data,
                is_tty,
                control_base_url_override,
                stream_stdout: false,
                manage_os_services: false,
            };
            dispatch(&ctx, command.as_ref()).await
        }
    }
}

/// Production entrypoint invoked by `src/main.rs`.
pub fn run_main() -> i32 {
    if let Some(code) = crate::migrate_source::ssh::maybe_handle_internal_ssh_askpass() {
        return code;
    }
    let argv: Vec<String> = std::env::args().collect();
    let env = config::env::current_process_env();
    let res = run_cli_sync(
        &argv,
        env,
        Arc::new(SystemCommandRunner),
        None,
        None,
        None,
        true,
    );
    if !res.stdout.is_empty() {
        println!("{}", res.stdout);
    }
    if !res.stderr.is_empty() {
        eprintln!("{}", res.stderr);
    }
    res.exit_code
}
