//! Command context and unified dispatcher for all 41+ BotSeat CLI subcommands.

pub mod account;
pub mod autostart;
pub mod bootstrap;
pub mod doctor;
pub mod engine;
pub mod install_report;
pub mod install_setup;
pub mod lifecycle;
pub mod migrate;
pub mod model;
pub mod notifications;
pub mod provider;
pub mod proxy;
pub mod resources;
pub mod status;
pub mod tailscale;
pub mod update;

use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use crate::args::Command;
use crate::config::paths::InstallationPaths;
use crate::errors::{CliError, CliResult};
use crate::i18n::Language;
use crate::process::CommandRunner;

/// Shared execution context passed to every command handler.
pub struct CommandContext {
    pub paths: InstallationPaths,
    pub language: Language,
    pub env: BTreeMap<String, String>,
    pub runner: Arc<dyn CommandRunner>,
    pub stdin_data: Option<Vec<u8>>,
    pub is_tty: bool,
    pub control_base_url_override: Option<String>,
    /// When true (production binary), streaming commands flush each NDJSON/`@@BOTSEAT_UPDATE@@` line
    /// to stdout immediately as it occurs.
    pub stream_stdout: bool,
    /// Whether OS background services (LaunchAgent / systemd user / Task Scheduler) should be touched.
    pub manage_os_services: bool,
}

impl CommandContext {
    /// Read bounded bytes from either injected test stdin or real `std::io::stdin()` with timeout.
    pub fn read_stdin_bounded(&self, max_bytes: usize, timeout: Duration) -> CliResult<Vec<u8>> {
        if let Some(data) = &self.stdin_data {
            if data.len() > max_bytes {
                return Err(CliError::invalid_input(format!(
                    "Stdin payload exceeds {max_bytes} bytes limit."
                ))
                .with_field("stdin"));
            }
            return Ok(data.clone());
        }

        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let res = std::io::stdin()
                .take((max_bytes + 1) as u64)
                .read_to_end(&mut buf)
                .map(|_| buf);
            let _ = tx.send(res);
        });

        match rx.recv_timeout(timeout) {
            Ok(Ok(buf)) => {
                if buf.len() > max_bytes {
                    return Err(CliError::invalid_input(format!(
                        "Stdin payload exceeds {max_bytes} bytes limit."
                    ))
                    .with_field("stdin"));
                }
                Ok(buf)
            }
            Ok(Err(e)) => Err(
                CliError::invalid_input(format!("Failed to read stdin: {e}")).with_field("stdin"),
            ),
            Err(_) => Err(CliError::invalid_input(format!(
                "Timed out waiting for stdin payload after {} ms.",
                timeout.as_millis()
            ))
            .with_field("stdin")),
        }
    }
}

/// Dispatch a parsed `Command` to its async handler.
pub async fn dispatch(ctx: &CommandContext, command: &Command) -> CliResult<String> {
    match command {
        Command::Help { topic } => Ok(crate::i18n::render_help(ctx.language, topic.as_deref())),
        Command::Version => Ok(format!("botseat {}", env!("CARGO_PKG_VERSION"))),
        Command::Install(args) => install_setup::run_install(ctx, args).await,
        Command::Setup(args) => install_setup::run_setup(ctx, args).await,
        Command::Bootstrap(args) => bootstrap::run(ctx, args).await,
        Command::Status(args) => status::run(ctx, args).await,
        Command::Doctor(args) => doctor::run(ctx, args).await,
        Command::Update(args) => update::run_update(ctx, args).await,
        Command::Migrate(cmd) => migrate::run(ctx, cmd).await,
        Command::Start => lifecycle::run_start(ctx).await,
        Command::Stop => lifecycle::run_stop(ctx).await,
        Command::Restart(args) => lifecycle::run_restart(ctx, args).await,
        Command::Logs(args) => lifecycle::run_logs(ctx, args).await,
        Command::Containers(args) => lifecycle::run_containers(ctx, args).await,
        Command::Uninstall(args) => lifecycle::run_uninstall(ctx, args).await,
        Command::Provider(cmd) => provider::run(ctx, cmd).await,
        Command::Model(cmd) => model::run(ctx, cmd).await,
        Command::Account(cmd) => account::run(ctx, cmd).await,
        Command::Engine(cmd) => engine::run(ctx, cmd).await,
        Command::Resources(cmd) => resources::run(ctx, cmd).await,
        Command::Proxy(cmd) => proxy::run(ctx, cmd).await,
        Command::Autostart(cmd) => autostart::run(ctx, cmd).await,
        Command::Notifications(cmd) => notifications::run(ctx, cmd).await,
        Command::Tailscale(cmd) => tailscale::run(ctx, cmd).await,
        Command::UpdateAgent(args) => update::run_agent(ctx, args).await,
        Command::UpdateWorker(args) => update::run_detached_worker(ctx, args).await,
    }
}
