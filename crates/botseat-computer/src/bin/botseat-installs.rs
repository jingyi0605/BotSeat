//! `botseat-installs` CLI for `FP-059` container self-installed package tracking & replay.
//!
//! Aligned with OutcomeGo's `installs-cli.ts`:
//! - User/Bot subcommands:
//!   - `botseat-installs` / `botseat-installs status` / `botseat-installs list [--json]`
//!   - `sudo botseat-installs forget <NAME>...`
//! - APT/DPKG hook & init subcommands (never fail apt/dpkg or container boot):
//!   - `botseat-installs snapshot`  (`DPkg::Pre-Invoke`)
//!   - `botseat-installs record`    (`DPkg::Post-Invoke` / `dpkg` `post-invoke`)
//!   - `botseat-installs dpkg-pre`  (`dpkg` `pre-invoke`)
//!   - `botseat-installs sources`   (`APT::Update::Post-Invoke` / graceful shutdown)
//!   - `botseat-installs replay`    (`botseat-box-init` background startup replay)

use std::path::PathBuf;

use botseat_computer::installs::{
    AptContext, DEFAULT_INSTALLS_ROOT, LanguageRebuildOptions, SystemCommandRunner, before_dpkg,
    describe_entry, detect_current_image, forget_packages, keep_sources, load_packages_manifest,
    read_live_replay_status, read_package_snapshot, read_saved_image, rebuild_language_packages,
    record_after_apt, replay_recorded_packages, save_image, snapshot_before_apt,
};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "botseat-installs",
    about = "Manage cross-rebuild container installs"
)]
struct Cli {
    #[arg(
        long,
        env = "BOTSEAT_INSTALLS_ROOT",
        default_value = DEFAULT_INSTALLS_ROOT
    )]
    root: PathBuf,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Show tracked packages and last replay status (default).
    Status {
        /// Output raw JSON manifest.
        #[arg(long)]
        json: bool,
    },
    /// Alias for `status`.
    List {
        /// Output raw JSON manifest.
        #[arg(long)]
        json: bool,
    },
    /// Stop tracking one or more packages across container rebuilds.
    Forget {
        #[arg(required = true)]
        names: Vec<String>,
    },
    /// Record pre-transaction dpkg snapshot (`DPkg::Pre-Invoke`).
    Snapshot,
    /// Record manual packages, sources, and prune caches after apt/dpkg (`DPkg::Post-Invoke`).
    Record,
    /// Preserve local `.deb` arguments before direct `dpkg -i` (`dpkg` `pre-invoke`).
    #[command(name = "dpkg-pre")]
    DpkgPre,
    /// Sync bot-added APT sources and keys (`APT::Update::Post-Invoke` & shutdown).
    Sources,
    /// Replay tracked packages and rebuild language packages after container rebuild.
    Replay {
        #[arg(long)]
        build_id: Option<String>,
    },
}

fn main() {
    let cli = Cli::parse();
    let runner = SystemCommandRunner;
    let ctx = AptContext::system(cli.root, &runner);

    let cmd = cli.command.unwrap_or(Commands::Status { json: false });
    let is_hook = matches!(
        cmd,
        Commands::Snapshot
            | Commands::Record
            | Commands::DpkgPre
            | Commands::Sources
            | Commands::Replay { .. }
    );

    let res: Result<i32, String> = match cmd {
        Commands::Status { json } | Commands::List { json } => run_status(&ctx, json).map(|()| 0),
        Commands::Forget { names } => run_forget(&ctx, &names),
        Commands::Snapshot => snapshot_before_apt(&ctx).map(|()| 0),
        Commands::Record => record_after_apt(&ctx).map(|_| 0),
        Commands::DpkgPre => before_dpkg(&ctx, None, None).map(|()| 0),
        Commands::Sources => keep_sources(&ctx).map(|()| 0),
        Commands::Replay { build_id } => run_replay(&ctx, build_id.as_deref()).map(|()| 0),
    };

    match res {
        Ok(code) => {
            if code != 0 && !is_hook {
                std::process::exit(code);
            }
        }
        Err(err) => {
            eprintln!("[botseat-installs] ERROR: {err}");
            // Hook commands must never break apt/dpkg transactions or container boot.
            if !is_hook {
                std::process::exit(1);
            }
        }
    }
}

fn run_status(ctx: &AptContext<'_>, as_json: bool) -> Result<(), String> {
    let manifest = load_packages_manifest(&ctx.paths.packages)?;
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&manifest).unwrap_or_else(|_| "{}".to_owned())
        );
        return Ok(());
    }

    let installed = read_package_snapshot(ctx)
        .map(|s| s.installed)
        .unwrap_or_default();
    if manifest.packages.is_empty() {
        println!(
            "No apt packages are recorded; the computer reinstalls apt packages installed beyond its image when it starts."
        );
    } else {
        println!(
            "apt packages the computer reinstalls when it starts ({}):",
            manifest.packages.len()
        );
        for (name, entry) in &manifest.packages {
            println!(
                "  {}",
                describe_entry(name, entry, installed.contains_key(name))
            );
        }
    }

    let untracked: Vec<&str> = manifest
        .forgotten
        .iter()
        .filter(|n| installed.contains_key(n.as_str()))
        .map(String::as_str)
        .collect();
    if !untracked.is_empty() {
        println!(
            "Forgotten, so not tracked while installed: {}",
            untracked.join(", ")
        );
    }

    if let Some(last) = read_live_replay_status(&ctx.paths.status) {
        let state_desc = if last.state == "running" {
            "still reinstalling".to_owned()
        } else {
            format!("restored {}", last.restored.len())
        };
        println!(
            "Last start: {}, {}. Log: {}",
            last.started_at.to_rfc3339(),
            state_desc,
            ctx.paths.log.display()
        );
    }

    println!(
        "Also kept: the home folder, /workspace and everything under /usr/local. To stop tracking a package: sudo botseat-installs forget NAME..."
    );
    Ok(())
}

fn run_forget(ctx: &AptContext<'_>, names: &[String]) -> Result<i32, String> {
    #[cfg(unix)]
    if unsafe { libc::geteuid() } != 0
        && std::env::var("BOTSEAT_INSTALLS_ALLOW_NON_ROOT").as_deref() != Ok("1")
    {
        return Err(format!(
            "run it with sudo: sudo botseat-installs forget {}",
            names.join(" ")
        ));
    }

    let (forgotten, unknown) = forget_packages(ctx, names)?;
    if !forgotten.is_empty() {
        println!(
            "No longer tracked: {}. They aren't reinstalled at start. Removing one and installing it again tracks it again.",
            forgotten.join(", ")
        );
    }
    if !unknown.is_empty() {
        eprintln!("Not recorded: {}", unknown.join(", "));
        return Ok(1);
    }
    Ok(0)
}

fn run_replay(ctx: &AptContext<'_>, build_id_override: Option<&str>) -> Result<(), String> {
    let previous = read_saved_image(&ctx.paths);
    let current = detect_current_image(ctx.runner, &ctx.image.build_id, build_id_override);

    let status = replay_recorded_packages(ctx, Some(&current.build), |replay_status| {
        let opts = LanguageRebuildOptions::default();
        replay_status.languages =
            rebuild_language_packages(previous.as_ref(), &current, &opts, ctx.runner);
        save_image(&ctx.paths, &current)
    })?;

    if !status.restored.is_empty() || !status.failed.is_empty() || !status.pending.is_empty() {
        eprintln!(
            "[botseat-installs] Replay finished: restored={}, failed={}, pending={} (log: {})",
            status.restored.len(),
            status.failed.len(),
            status.pending.len(),
            ctx.paths.log.display()
        );
    }
    Ok(())
}
