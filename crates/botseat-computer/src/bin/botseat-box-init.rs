//! Pure Rust PID 1 (`botseat-box-init`) for the single `computer` container (`FP-046`).
//!
//! Responsibilities:
//! 1. Read-only verify finite container root `/sys/fs/cgroup/memory.max` (>= 64 MiB, `nsdelegate` safe)
//!    and create delegated `supervisor/` + `desktops/` subgroups with `+memory` (running as root).
//! 2. Initialize persistent volume layout, permissions, safe `/home/box/agent-data` symlink, and sudoers.
//! 3. Optional 5-stage Linux network bootstrap (`table inet botseat_network`, `botseat0`, policy routes,
//!    `rp_filter=0`/`src_valid_mark=1`) with reverse rollback & `/run/botseat-network-ready` marker.
//! 4. Dispatch background `botseat-installs replay` without blocking `8790` readiness.
//! 5. Drop privileges to `BOTSEAT_AGENT_UID`/`BOTSEAT_AGENT_GID` (`box` user) when spawning
//!    `botseat-computer`, reap all zombies (`waitpid(-1, WNOHANG)`), and forward `SIGTERM`/`SIGINT`
//!    within the Compose `stop_grace_period: 30s` budget.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use botseat_computer::init::cgroup::bootstrap_delegated_cgroups;
use botseat_computer::init::run_staged_network_bootstrap;
use botseat_computer::init::volumes::{VolumeLayout, initialize_volumes};
use botseat_computer::network::LinuxNetworkStageExecutor;
use botseat_core::network_policy::ComputerNetworkPolicy;

const GRACEFUL_STOP_BUDGET_SECS: u64 = 25;

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_signal(_sig: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_signal_handlers() {
    unsafe {
        libc::signal(
            libc::SIGTERM,
            handle_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_signal as *const () as libc::sighandler_t,
        );
    }
}

#[cfg(not(unix))]
fn install_signal_handlers() {}

fn main() {
    install_signal_handlers();
    let exit_code = match run_init() {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("[botseat-box-init] FATAL: {msg}");
            1
        }
    };
    std::process::exit(exit_code);
}

fn env_flag_enabled(name: &str, default: bool) -> bool {
    std::env::var(name)
        .ok()
        .map(|v| {
            !matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "false" | "off" | "no"
            )
        })
        .unwrap_or(default)
}

fn run_init() -> Result<i32, String> {
    // 1. Optional cgroup v2 root check & delegated subgroup setup (Fail-Closed when enabled).
    let mem_limit_enabled = env_flag_enabled("BOTSEAT_DESKTOP_MEMORY_LIMIT", true);

    if mem_limit_enabled {
        let cgroup_root = std::env::var("BOTSEAT_CGROUP_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/sys/fs/cgroup"));
        let require_magic =
            cfg!(target_os = "linux") && std::env::var("BOTSEAT_CGROUP_ROOT").is_err();
        let report = bootstrap_delegated_cgroups(&cgroup_root, require_magic)?;
        if report.delegated_subgroups_ready {
            eprintln!(
                "[botseat-box-init] cgroup_v2 status=delegated root_memory_max_bytes={} supervisor={} desktops={}",
                report.root_memory_max_bytes,
                report.supervisor_dir.display(),
                report.desktops_dir.display()
            );
        } else {
            eprintln!(
                "[botseat-box-init] WARN cgroup_v2 status=degraded_readonly root_memory_max_bytes={} reason={}",
                report.root_memory_max_bytes,
                report.degraded_reason.as_deref().unwrap_or("unknown")
            );
        }
    }

    // 2. Persistent volumes, permissions, safe agent-data symlink, sudoers.
    let agent_uid: u32 = std::env::var("BOTSEAT_AGENT_UID")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1000);
    let agent_gid: u32 = std::env::var("BOTSEAT_AGENT_GID")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(agent_uid);
    let layout = if let Ok(custom_home) = std::env::var("BOTSEAT_INIT_HOME_DIR") {
        let home = PathBuf::from(custom_home);
        VolumeLayout {
            sand_data_dir: home.join("sand-data"),
            agent_data_link: home.join("agent-data"),
            workspace_dir: std::env::var("BOTSEAT_WORKSPACE_ROOT")
                .map(PathBuf::from)
                .unwrap_or_else(|_| home.join("workspace")),
            installs_var_dir: home.join("var-lib-botseat"),
            credentials_dir: home.join(".botseat/credentials"),
            sudoers_file: None,
            home_dir: home,
            agent_uid,
            agent_gid,
        }
    } else {
        VolumeLayout::default_container(agent_uid, agent_gid)
    };
    initialize_volumes(&layout)?;

    // Ensure box-store and .botseat state directories are also owned by `agent_uid:agent_gid`
    // before dropping privileges.
    let state_dir = std::env::var("BOTSEAT_COMPUTER_STATE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| layout.home_dir.join(".botseat"));
    let box_store_dir = std::env::var("BOTSEAT_BOX_STORE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| layout.home_dir.join("box-store"));
    for dir in [&state_dir, &box_store_dir] {
        let _ = std::fs::create_dir_all(dir);
        #[cfg(unix)]
        if unsafe { libc::geteuid() } == 0
            && let Ok(cpath) = std::ffi::CString::new(dir.to_string_lossy().as_bytes())
        {
            unsafe {
                libc::chown(cpath.as_ptr(), agent_uid, agent_gid);
            }
        }
    }

    // 3. Staged Linux network bootstrap (only when enabled; runs as root before privilege drop).
    let net_bootstrap = env_flag_enabled("BOTSEAT_COMPUTER_NETWORK", false)
        || env_flag_enabled("BOTSEAT_NETWORK_BOOTSTRAP", false);
    if net_bootstrap {
        let ready_marker = std::env::var("BOTSEAT_NETWORK_READY_MARKER")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/run/botseat-network-ready"));
        let mgmt_ip = std::env::var("BOTSEAT_MANAGEMENT_IP")
            .ok()
            .and_then(|s| s.parse().ok());
        let mgmt_port = std::env::var("BOTSEAT_MANAGEMENT_PORT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(8787);
        let mut net_exec = LinuxNetworkStageExecutor::new(
            ComputerNetworkPolicy::default(),
            Vec::new(),
            mgmt_ip,
            mgmt_port,
            false,
        );
        let net_report = run_staged_network_bootstrap(&mut net_exec, &ready_marker)?;
        eprintln!(
            "[botseat-box-init] Staged network bootstrap ready ({} stages, marker={})",
            net_report.stages_completed.len(),
            ready_marker.display()
        );
    }

    // 4. Fire background `botseat-installs replay` asynchronously without blocking 8790 readiness.
    if let Some(installs_bin) = locate_sibling_bin("botseat-installs") {
        let _ = Command::new(installs_bin)
            .arg("replay")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    // 5. Spawn & supervise `botseat-computer` (or explicit passthrough command) as non-root `box`.
    let passthrough: Vec<String> = std::env::args().skip(1).collect();
    let mut cmd = if !passthrough.is_empty() {
        let mut c = Command::new(&passthrough[0]);
        c.args(&passthrough[1..]);
        c
    } else {
        let comp_bin = std::env::var("BOTSEAT_COMPUTER_BIN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| locate_sibling_bin("botseat-computer"))
            .unwrap_or_else(|| PathBuf::from("/usr/lib/botseat/botseat-computer"));
        Command::new(comp_bin)
    };
    cmd.stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .env("HOME", layout.home_dir.display().to_string());

    // Drop privileges from root -> `BOTSEAT_AGENT_UID:BOTSEAT_AGENT_GID` (`box`) per P1-5 / FP-046.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if unsafe { libc::geteuid() } == 0 && agent_uid != 0 {
            cmd.uid(agent_uid).gid(agent_gid);
            cmd.env("USER", "box").env("LOGNAME", "box");
            eprintln!(
                "[botseat-box-init] Dropping privileges for managed process to uid={agent_uid} gid={agent_gid}"
            );
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn botseat-computer: {e}"))?;
    eprintln!(
        "[botseat-box-init] Supervising botseat-computer pid={}",
        child.id()
    );

    loop {
        if SHUTDOWN_REQUESTED.load(Ordering::SeqCst) {
            eprintln!("[botseat-box-init] Forwarding SIGTERM to botseat-computer");
            let code = stop_child_gracefully(&mut child);
            reap_zombies();
            return Ok(code);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                reap_zombies();
                return Ok(status.code().unwrap_or(1));
            }
            Ok(None) => {}
            Err(e) => {
                return Err(format!("wait error: {e}"));
            }
        }
        reap_zombies();
        thread::sleep(Duration::from_millis(100));
    }
}

fn stop_child_gracefully(child: &mut Child) -> i32 {
    #[cfg(unix)]
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(GRACEFUL_STOP_BUDGET_SECS);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => return status.code().unwrap_or(0),
            Ok(None) => {
                reap_zombies();
                thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return 1,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    137
}

fn locate_sibling_bin(name: &str) -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    let standard = Path::new("/usr/lib/botseat").join(name);
    if standard.is_file() {
        return Some(standard);
    }
    None
}

#[cfg(unix)]
fn reap_zombies() {
    loop {
        let mut status: libc::c_int = 0;
        let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if pid <= 0 {
            break;
        }
    }
}

#[cfg(not(unix))]
fn reap_zombies() {}
