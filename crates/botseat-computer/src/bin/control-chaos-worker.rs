//! Deterministic subprocess worker used by real `SIGKILL` screen-control crash-recovery tests (`C-3`).
//!
//! Reads a single `TakeoverRequest` from CLI flags, opens `ComputerControlStore` at `--state-dir`,
//! optionally pauses at `before-persist` or `after-persist-before-ack` while printing `READY:<stage>`
//! to stdout so the test harness can deliver a real OS `SIGKILL` (`kill -9`) at the exact boundary!

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use botseat_computer::screen::{ComputerControlStore, ControlChaosHook, TakeoverRequest};
use clap::Parser;

#[derive(Debug, Parser)]
struct Args {
    #[arg(long)]
    state_dir: PathBuf,
    #[arg(long)]
    bot_id: String,
    #[arg(long)]
    control_id: String,
    #[arg(long, default_value_t = true)]
    active: bool,
    #[arg(long, default_value_t = false)]
    force: bool,
    #[arg(long)]
    generation: Option<u64>,
    /// Pause point: `none`, `before-persist`, or `after-persist-before-ack`.
    #[arg(long, default_value = "none")]
    pause_at: String,
}

struct PauseHook {
    pause_at: String,
}

impl ControlChaosHook for PauseHook {
    fn before_persist(&self) {
        if self.pause_at == "before-persist" {
            println!("READY:before-persist");
            let _ = std::io::stdout().flush();
            thread::sleep(Duration::from_secs(30));
        }
    }

    fn after_persist_before_ack(&self) {
        if self.pause_at == "after-persist-before-ack" {
            println!("READY:after-persist-before-ack");
            let _ = std::io::stdout().flush();
            thread::sleep(Duration::from_secs(30));
        }
    }
}

fn main() {
    let args = Args::parse();
    let store = ComputerControlStore::open(&args.state_dir)
        .expect("open control store")
        .with_chaos_hook(Arc::new(PauseHook {
            pause_at: args.pause_at,
        }));

    let req = TakeoverRequest {
        cwd: None,
        active: args.active,
        renew: false,
        activity: true,
        control_id: Some(args.control_id),
        generation: args.generation,
        force: args.force,
    };

    match store.takeover(&args.bot_id, &req) {
        Ok(res) => {
            println!(
                "ACK:{}",
                serde_json::to_string(&res).expect("serialize result")
            );
        }
        Err(err) => {
            eprintln!("ERR:{}:{}", err.code(), err.message());
            std::process::exit(2);
        }
    }
}
