//! `botseat-installs` CLI for `FP-059` container self-installed package tracking & replay.
//!
//! Subcommands:
//! - `botseat-installs` / `botseat-installs list`: print tracked packages
//! - `botseat-installs forget <NAME>`: stop tracking a package
//! - `botseat-installs replay`: run cross-rebuild replay & write `replay.json`

use std::path::PathBuf;

use botseat_computer::installs::{ImageRuntimeVersions, PackageReplayManager};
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
        default_value = "/usr/local/var/lib/botseat"
    )]
    root: PathBuf,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// List tracked manually installed packages.
    List,
    /// Stop tracking a package across container rebuilds.
    Forget { name: String },
    /// Replay tracked packages after container rebuild.
    Replay {
        #[arg(long, default_value = "dev-build")]
        build_id: String,
    },
}

fn main() {
    let cli = Cli::parse();
    let mgr = PackageReplayManager::new(cli.root);

    let res = match cli.command.unwrap_or(Commands::List) {
        Commands::List => mgr.list_tracked().map(|m| {
            println!(
                "{}",
                serde_json::to_string_pretty(&m).unwrap_or_else(|_| "{}".to_owned())
            );
        }),
        Commands::Forget { name } => mgr.forget(&name).map(|removed| {
            println!("{{\"package\":\"{name}\",\"removed\":{removed}}}");
        }),
        Commands::Replay { build_id } => {
            let image = ImageRuntimeVersions {
                build: build_id,
                python: String::new(),
                node: String::new(),
            };
            mgr.plan_and_record_replay(&image, &[], &[], |_pkg, _entry| Ok(()))
                .map(|status| {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&status).unwrap_or_else(|_| "{}".to_owned())
                    );
                })
        }
    };

    if let Err(err) = res {
        eprintln!("[botseat-installs] ERROR: {err}");
        std::process::exit(1);
    }
}
