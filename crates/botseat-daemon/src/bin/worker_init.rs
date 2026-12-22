//! Rust PID 1 supervisor (`botseat-worker-init`) for the single `worker` container (`FP-017`).
//!
//! Responsibilities (and strict boundaries):
//! 1. Unified space & DB resolution via `SpaceEnvResolver` — if ANY enterprise signal exists and
//!    external `DATABASE_URL` is missing/invalid (or `embedded` requested), Fail-Closed non-zero
//!    exit IMMEDIATELY BEFORE touching `/data/postgres` or invoking `initdb`.
//! 2. Directory initialization (`/data/assets`; `/data/postgres` & `/run/postgresql` only in embedded mode).
//! 3. Personal embedded PG17 lifecycle (runs as non-root `postgres` user, validates no legacy Prisma
//!    marker tables, waits for `pg_isready`, ensures `botseat` DB exists). External/Enterprise mode
//!    starts ZERO embedded PG17 processes.
//! 4. `--pg-only-maintenance` offline recovery/backup mode: starts embedded PG17 ONLY, NEVER starts
//!    `botseat-daemon` and NEVER runs `sqlx` migrations; runs optional `pg_dump`/`psql` command (or
//!    waits for SIGTERM) and shuts PG17 down cleanly via `pg_ctl stop -m fast`.
//! 5. Strictly NEVER runs SQL migrations (`botseat-daemon` is the sole migration executor).
//! 6. 60s `SIGTERM`/`SIGINT` graceful shutdown sequence: forwards `SIGTERM` to `botseat-daemon`,
//!    waits up to 35s for clean exit, then runs `pg_ctl -D /data/postgres -m fast -w -t 20 stop`.

use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use botseat_core::{DbMode, SpaceEnvResolver};

const DEFAULT_PGDATA: &str = "/data/postgres";
const DEFAULT_ASSET_DIR: &str = "/data/assets";
const DEFAULT_PG_RUN_DIR: &str = "/run/postgresql";
const DEFAULT_BOTSEAT_RUN_DIR: &str = "/run/botseat";
const DEFAULT_PG_USER: &str = "botseat";
const DEFAULT_PG_DB: &str = "botseat";

const DAEMON_SHUTDOWN_BUDGET_SECS: u64 = 35;
const PG_SHUTDOWN_TIMEOUT_SECS: u64 = 20;

const LEGACY_PRISMA_MARKERS: &[&str] = &[
    "_prisma_migrations",
    "botseat_bot",
    "botseat_user",
    "botseat_channel_message",
    "botseat_outcome",
];

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_shutdown_signal(_sig: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_signal_handlers() {
    unsafe {
        libc::signal(
            libc::SIGTERM,
            handle_shutdown_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_shutdown_signal as *const () as libc::sighandler_t,
        );
    }
}

#[cfg(not(unix))]
fn install_signal_handlers() {}

#[derive(Debug)]
struct InitArgs {
    pg_only_maintenance: bool,
    passthrough_args: Vec<String>,
}

fn parse_args() -> InitArgs {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut pg_only_maintenance = false;
    let mut passthrough_args = Vec::new();
    let mut after_sep = false;

    for arg in raw {
        if after_sep {
            passthrough_args.push(arg);
            continue;
        }
        if arg == "--" {
            after_sep = true;
            continue;
        }
        if arg == "--pg-only-maintenance" {
            pg_only_maintenance = true;
            continue;
        }
        passthrough_args.push(arg);
    }

    InitArgs {
        pg_only_maintenance,
        passthrough_args,
    }
}

fn main() {
    install_signal_handlers();
    let args = parse_args();

    let exit_code = match run_supervisor(args) {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("[botseat-worker-init] FATAL: {msg}");
            1
        }
    };
    std::process::exit(exit_code);
}

fn run_supervisor(args: InitArgs) -> Result<i32, String> {
    // Step 1: Fail-Closed Space & DB mode resolution BEFORE touching filesystem or initdb!
    let resolved = SpaceEnvResolver::resolve(|k| std::env::var(k).ok()).map_err(|e| {
        format!(
            "Space/DB environment validation failed ({}): {}",
            e.code(),
            e.message()
        )
    })?;

    eprintln!(
        "[botseat-worker-init] Resolved serverKind={} spaceType={} dbMode={} sandboxProvider={} pgOnlyMaintenance={}",
        resolved.server_kind.as_str(),
        resolved.space_type.as_str(),
        resolved.db_mode.as_str(),
        resolved.sandbox_provider.as_str(),
        args.pg_only_maintenance
    );

    if args.pg_only_maintenance && resolved.db_mode != DbMode::Embedded {
        return Err(
            "--pg-only-maintenance is only valid in embedded PostgreSQL mode (BOTSEAT_DB_MODE=embedded)"
                .to_owned(),
        );
    }

    // Step 2: Ensure asset directory and private `/run/botseat` (`0700`) runtime socket directory exist
    let asset_dir = std::env::var("BOTSEAT_ASSET_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_ASSET_DIR.to_owned());
    fs::create_dir_all(&asset_dir)
        .map_err(|e| format!("Failed to create asset directory '{asset_dir}': {e}"))?;

    ensure_botseat_run_dir()?;

    let pgdata = std::env::var("PGDATA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_PGDATA.to_owned());

    let mut embedded_pg_started = false;
    let effective_database_url: String;

    // Step 3: Embedded PG17 lifecycle (STRICTLY skipped in External / Enterprise mode)
    if resolved.db_mode == DbMode::Embedded {
        let pg_bins = locate_pg_bin_dir()?;
        let pg_user_ids = resolve_postgres_ugid();
        start_embedded_postgres(&pg_bins, Path::new(&pgdata), pg_user_ids)?;
        embedded_pg_started = true;

        effective_database_url =
            format!("postgres://{DEFAULT_PG_USER}@127.0.0.1:5432/{DEFAULT_PG_DB}");

        // PG-only offline maintenance entry point (never starts daemon, never runs migrations!)
        if args.pg_only_maintenance {
            eprintln!(
                "[botseat-worker-init] Embedded PG17 ready in --pg-only-maintenance mode (daemon & migrations disabled)"
            );
            let code = if !args.passthrough_args.is_empty() {
                run_maintenance_command(&args.passthrough_args, &effective_database_url)?
            } else {
                while !SHUTDOWN_REQUESTED.load(Ordering::SeqCst) {
                    reap_zombies();
                    thread::sleep(Duration::from_millis(100));
                }
                0
            };
            stop_embedded_postgres(&pg_bins, Path::new(&pgdata), pg_user_ids)?;
            return Ok(code);
        }

        // Fail-Closed check: reject legacy Prisma marker tables on `/data/postgres` volume
        if let Err(err) = check_no_legacy_prisma_tables(&pg_bins, pg_user_ids) {
            let _ = stop_embedded_postgres(&pg_bins, Path::new(&pgdata), pg_user_ids);
            return Err(err);
        }
    } else {
        effective_database_url = resolved
            .database_url
            .clone()
            .ok_or_else(|| "External DATABASE_URL is missing".to_owned())?;
    }

    // Step 4: Spawn `botseat-daemon` (which is the sole migration executor)
    let daemon_bin = locate_daemon_bin()?;
    let role = std::env::var("BOTSEAT_DAEMON_ROLE")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "all".to_owned());

    let mut cmd = Command::new(&daemon_bin);
    if args.passthrough_args.is_empty() {
        cmd.arg(format!("--role={role}"));
    } else {
        cmd.args(&args.passthrough_args);
    }
    cmd.env("DATABASE_URL", &effective_database_url)
        .env("BOTSEAT_ASSET_DIR", &asset_dir)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let mut daemon_child = cmd.spawn().map_err(|e| {
        format!(
            "Failed to spawn botseat-daemon ({}): {e}",
            daemon_bin.display()
        )
    })?;
    eprintln!(
        "[botseat-worker-init] Started botseat-daemon pid={} role={role}",
        daemon_child.id()
    );

    // Step 5: Supervise child & reap zombies until daemon exits or SIGTERM/SIGINT arrives
    let daemon_exit_code: i32;
    loop {
        if SHUTDOWN_REQUESTED.load(Ordering::SeqCst) {
            eprintln!(
                "[botseat-worker-init] Shutdown requested; forwarding SIGTERM to botseat-daemon"
            );
            daemon_exit_code = gracefully_stop_daemon(&mut daemon_child);
            break;
        }

        match daemon_child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().unwrap_or(1);
                eprintln!("[botseat-worker-init] botseat-daemon exited with status {code}");
                daemon_exit_code = code;
                break;
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("[botseat-worker-init] Error waiting for botseat-daemon: {e}");
                daemon_exit_code = 1;
                break;
            }
        }

        reap_zombies();
        thread::sleep(Duration::from_millis(100));
    }

    // Step 6: If embedded PG17 was started, stop it cleanly AFTER daemon has exited
    if embedded_pg_started {
        let pg_bins = locate_pg_bin_dir()?;
        let pg_user_ids = resolve_postgres_ugid();
        stop_embedded_postgres(&pg_bins, Path::new(&pgdata), pg_user_ids)?;
    }

    Ok(daemon_exit_code)
}

fn run_maintenance_command(cmd_args: &[String], database_url: &str) -> Result<i32, String> {
    let status = Command::new(&cmd_args[0])
        .args(&cmd_args[1..])
        .env("DATABASE_URL", database_url)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|e| format!("Failed to run maintenance command '{}': {e}", cmd_args[0]))?;
    Ok(status.code().unwrap_or(1))
}

fn gracefully_stop_daemon(child: &mut Child) -> i32 {
    #[cfg(unix)]
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }

    let deadline = Instant::now() + Duration::from_secs(DAEMON_SHUTDOWN_BUDGET_SECS);
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) => {
                return status.code().unwrap_or(0);
            }
            Ok(None) => {
                reap_zombies();
                thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return 1,
        }
    }

    eprintln!(
        "[botseat-worker-init] botseat-daemon did not exit within {DAEMON_SHUTDOWN_BUDGET_SECS}s; sending SIGKILL"
    );
    let _ = child.kill();
    let _ = child.wait();
    137
}

fn start_embedded_postgres(
    pg_bins: &Path,
    pgdata: &Path,
    ugid: Option<(u32, u32)>,
) -> Result<(), String> {
    fs::create_dir_all(pgdata)
        .map_err(|e| format!("Failed to create PGDATA '{}': {e}", pgdata.display()))?;
    fs::create_dir_all(DEFAULT_PG_RUN_DIR)
        .map_err(|e| format!("Failed to create '{DEFAULT_PG_RUN_DIR}': {e}"))?;

    if let Some((uid, gid)) = ugid {
        chown_path(pgdata, uid, gid)?;
        chown_path(Path::new(DEFAULT_PG_RUN_DIR), uid, gid)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(pgdata, fs::Permissions::from_mode(0o700));
        }
    }

    let pg_version = pgdata.join("PG_VERSION");
    if !pg_version.exists() {
        eprintln!(
            "[botseat-worker-init] Initializing new PostgreSQL 17 cluster in {}",
            pgdata.display()
        );
        let mut initdb = Command::new(pg_bins.join("initdb"));
        initdb
            .arg("-D")
            .arg(pgdata)
            .arg("--encoding=UTF8")
            .arg("--locale=C.UTF-8")
            .arg("-U")
            .arg(DEFAULT_PG_USER)
            .arg("--auth=trust");
        apply_ugid(&mut initdb, ugid);
        let status = initdb
            .status()
            .map_err(|e| format!("Failed to execute initdb: {e}"))?;
        if !status.success() {
            return Err(format!("initdb exited with status {status}"));
        }
    }

    // Start PostgreSQL 17 listening only on 127.0.0.1:5432 and Unix socket /run/postgresql
    let mut pg_ctl = Command::new(pg_bins.join("pg_ctl"));
    pg_ctl
        .arg("-D")
        .arg(pgdata)
        .arg("-o")
        .arg(format!("-h 127.0.0.1 -p 5432 -k {DEFAULT_PG_RUN_DIR}"))
        .arg("-w")
        .arg("-t")
        .arg("30")
        .arg("start");
    apply_ugid(&mut pg_ctl, ugid);
    let status = pg_ctl
        .status()
        .map_err(|e| format!("Failed to start embedded PostgreSQL 17: {e}"))?;
    if !status.success() {
        return Err(format!("pg_ctl start exited with status {status}"));
    }

    // Wait for pg_isready (up to 30s)
    let ready_deadline = Instant::now() + Duration::from_secs(30);
    let mut ready = false;
    while Instant::now() < ready_deadline {
        let mut probe = Command::new(pg_bins.join("pg_isready"));
        probe
            .arg("-h")
            .arg("127.0.0.1")
            .arg("-p")
            .arg("5432")
            .arg("-U")
            .arg(DEFAULT_PG_USER)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        apply_ugid(&mut probe, ugid);
        if probe.status().is_ok_and(|s| s.success()) {
            ready = true;
            break;
        }
        thread::sleep(Duration::from_millis(150));
    }
    if !ready {
        return Err("Embedded PostgreSQL 17 did not become ready within 30s".to_owned());
    }

    // Ensure `botseat` database exists
    let mut check_db = Command::new(pg_bins.join("psql"));
    check_db
        .arg("-h")
        .arg("127.0.0.1")
        .arg("-p")
        .arg("5432")
        .arg("-U")
        .arg(DEFAULT_PG_USER)
        .arg("-d")
        .arg("postgres")
        .arg("-tAc")
        .arg(format!(
            "SELECT 1 FROM pg_database WHERE datname = '{DEFAULT_PG_DB}'"
        ));
    apply_ugid(&mut check_db, ugid);
    let out = check_db
        .output()
        .map_err(|e| format!("Failed to query pg_database: {e}"))?;
    if String::from_utf8_lossy(&out.stdout).trim() != "1" {
        let mut create_db = Command::new(pg_bins.join("psql"));
        create_db
            .arg("-h")
            .arg("127.0.0.1")
            .arg("-p")
            .arg("5432")
            .arg("-U")
            .arg(DEFAULT_PG_USER)
            .arg("-d")
            .arg("postgres")
            .arg("-c")
            .arg(format!("CREATE DATABASE {DEFAULT_PG_DB}"));
        apply_ugid(&mut create_db, ugid);
        let st = create_db
            .status()
            .map_err(|e| format!("Failed to create database '{DEFAULT_PG_DB}': {e}"))?;
        if !st.success() {
            return Err(format!("CREATE DATABASE failed with {st}"));
        }
    }

    Ok(())
}

fn check_no_legacy_prisma_tables(pg_bins: &Path, ugid: Option<(u32, u32)>) -> Result<(), String> {
    let quoted: Vec<String> = LEGACY_PRISMA_MARKERS
        .iter()
        .map(|t| format!("'{t}'"))
        .collect();
    let sql = format!(
        "SELECT tablename FROM pg_tables WHERE schemaname = 'public' AND tablename IN ({}) ORDER BY tablename",
        quoted.join(", ")
    );

    let mut cmd = Command::new(pg_bins.join("psql"));
    cmd.arg("-h")
        .arg("127.0.0.1")
        .arg("-p")
        .arg("5432")
        .arg("-U")
        .arg(DEFAULT_PG_USER)
        .arg("-d")
        .arg(DEFAULT_PG_DB)
        .arg("-tAc")
        .arg(&sql);
    apply_ugid(&mut cmd, ugid);
    let output = cmd
        .output()
        .map_err(|e| format!("Failed to check legacy Prisma marker tables: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Failed to query legacy Prisma marker tables (psql exited with {}): {}",
            output.status,
            stderr.trim()
        ));
    }
    let found = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !found.is_empty() {
        return Err(format!(
            "Legacy Prisma/v1 tables detected ({found}); refusing to boot on legacy volume. Export with `botseat migrate export` and import into a fresh `botseat_worker_pg` volume."
        ));
    }
    Ok(())
}

fn stop_embedded_postgres(
    pg_bins: &Path,
    pgdata: &Path,
    ugid: Option<(u32, u32)>,
) -> Result<(), String> {
    eprintln!(
        "[botseat-worker-init] Stopping embedded PostgreSQL 17 via pg_ctl -m fast -w -t {PG_SHUTDOWN_TIMEOUT_SECS}"
    );
    let mut stop = Command::new(pg_bins.join("pg_ctl"));
    stop.arg("-D")
        .arg(pgdata)
        .arg("-m")
        .arg("fast")
        .arg("-w")
        .arg("-t")
        .arg(PG_SHUTDOWN_TIMEOUT_SECS.to_string())
        .arg("stop");
    apply_ugid(&mut stop, ugid);
    let status = stop
        .status()
        .map_err(|e| format!("Failed to run pg_ctl stop: {e}"))?;
    if !status.success() {
        return Err(format!("pg_ctl stop exited with {status}"));
    }
    eprintln!("[botseat-worker-init] Embedded PostgreSQL 17 stopped cleanly");
    Ok(())
}

fn ensure_botseat_run_dir() -> Result<(), String> {
    let explicit_socket = std::env::var("BOTSEAT_PI_BRIDGE_SOCKET")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from);
    let (run_dir, is_explicit) = match explicit_socket.as_deref().and_then(Path::parent) {
        Some(parent) if !parent.as_os_str().is_empty() => (parent.to_path_buf(), true),
        _ => (PathBuf::from(DEFAULT_BOTSEAT_RUN_DIR), false),
    };

    match fs::create_dir_all(&run_dir) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&run_dir, fs::Permissions::from_mode(0o700));
            }
            Ok(())
        }
        Err(e) => {
            #[cfg(unix)]
            let is_root = unsafe { libc::geteuid() } == 0;
            #[cfg(not(unix))]
            let is_root = true;

            if is_root || is_explicit {
                Err(format!(
                    "Failed to create runtime socket directory '{}': {e}",
                    run_dir.display()
                ))
            } else {
                eprintln!(
                    "[botseat-worker-init] Non-root host run: skipping '{}': {e}",
                    run_dir.display()
                );
                Ok(())
            }
        }
    }
}

fn locate_pg_bin_dir() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("BOTSEAT_PG_BIN_DIR")
        && Path::new(&explicit).join("postgres").exists()
    {
        return Ok(PathBuf::from(explicit));
    }
    for candidate in [
        "/usr/libexec/postgresql17",
        "/usr/lib/postgresql/17/bin",
        "/usr/local/bin",
        "/usr/bin",
    ] {
        let p = Path::new(candidate);
        if p.join("initdb").exists() && p.join("pg_ctl").exists() {
            return Ok(p.to_path_buf());
        }
    }
    Err("PostgreSQL 17 binaries (initdb/pg_ctl/pg_isready/psql) not found".to_owned())
}

fn locate_daemon_bin() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("BOTSEAT_DAEMON_BIN")
        && Path::new(&explicit).exists()
    {
        return Ok(PathBuf::from(explicit));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("botseat-daemon");
        if sibling.exists() {
            return Ok(sibling);
        }
    }
    for candidate in ["/usr/local/bin/botseat-daemon", "/usr/bin/botseat-daemon"] {
        if Path::new(candidate).exists() {
            return Ok(PathBuf::from(candidate));
        }
    }
    Ok(PathBuf::from("botseat-daemon"))
}

#[cfg(unix)]
fn resolve_postgres_ugid() -> Option<(u32, u32)> {
    // Only drop privileges to `postgres` when currently running as root (uid 0)
    let euid = unsafe { libc::geteuid() };
    if euid != 0 {
        return None;
    }
    let name = CString::new("postgres").ok()?;
    let pw = unsafe { libc::getpwnam(name.as_ptr()) };
    if pw.is_null() {
        return None;
    }
    unsafe { Some(((*pw).pw_uid, (*pw).pw_gid)) }
}

#[cfg(not(unix))]
fn resolve_postgres_ugid() -> Option<(u32, u32)> {
    None
}

#[cfg(unix)]
fn apply_ugid(cmd: &mut Command, ugid: Option<(u32, u32)>) {
    use std::os::unix::process::CommandExt;
    if let Some((uid, gid)) = ugid {
        cmd.uid(uid).gid(gid);
    }
}

#[cfg(not(unix))]
fn apply_ugid(_cmd: &mut Command, _ugid: Option<(u32, u32)>) {}

#[cfg(unix)]
fn chown_path(path: &Path, uid: u32, gid: u32) -> Result<(), String> {
    let c_path = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| "Invalid path for chown".to_owned())?;
    let rc = unsafe { libc::chown(c_path.as_ptr(), uid, gid) };
    if rc != 0 {
        return Err(format!(
            "chown({}, {uid}:{gid}) failed: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn chown_path(_path: &Path, _uid: u32, _gid: u32) -> Result<(), String> {
    Ok(())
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
