//! Container-free native execution engine (`EngineKind::Native`, `Spec 007.2`).
//!
//! Runs `botseat-daemon` directly as a host OS process backed by either a host-native
//! PostgreSQL 17 cluster (`initdb` + `pg_ctl` on loopback) or an external `DATABASE_URL`,
//! requiring ZERO Docker, ZERO Lima VM, and ZERO WSL2 on both macOS and Windows.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::time::{Duration, Instant};

use crate::config::atomic::{ensure_dir_0700, write_atomic_0600};
use crate::config::manifest::EngineKind;
use crate::config::paths::InstallationPaths;
use crate::engine::{EngineDetection, EngineProvider, EngineState, detect_host_resources};
use crate::errors::{CliError, CliResult, DeployErrorCode};
use crate::process::{CommandRunner, CommandSpec};

pub const DEFAULT_NATIVE_PG_PORT_START: u16 = 55432;
pub const DEFAULT_NATIVE_PG_PORT_END: u16 = 55532;
const NATIVE_PG_USER: &str = "botseat";
const NATIVE_PG_DB: &str = "botseat";

/// Container-free native process engine (`engine.kind = "native"`).
#[derive(Debug, Clone)]
pub struct NativeEngine {
    pub paths: InstallationPaths,
}

impl NativeEngine {
    pub fn new(paths: InstallationPaths) -> Self {
        Self { paths }
    }
}

impl EngineProvider for NativeEngine {
    fn kind(&self) -> EngineKind {
        EngineKind::Native
    }

    fn detect(&self, _runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        let host = detect_host_resources(&self.paths.root);
        let daemon = resolve_native_daemon_bin(&self.paths, &BTreeMap::new());
        let pg = resolve_native_postgres_bin_dir(&self.paths, &BTreeMap::new());
        let sb = botseat_os_sandbox::probe_os_sandbox();

        let state = if daemon.is_some() {
            EngineState::Ready
        } else {
            EngineState::NeedsSetup
        };

        let detail = format!(
            "native-host (daemon={}, pg17={}, os_sandbox={})",
            daemon
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "missing".to_owned()),
            pg.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "external-or-not-found".to_owned()),
            if sb.available {
                sb.backend_name.as_str()
            } else {
                "unavailable"
            }
        );

        Ok(EngineDetection {
            kind: EngineKind::Native,
            state,
            name: Some("botseat-native".to_owned()),
            docker_version: None,
            compose_version: None,
            cgroup_version: None,
            memory_bytes: Some(host.memory_bytes),
            cpu_cores: Some(host.cpu_cores),
            detail: Some(detail),
        })
    }

    fn ensure_ready(&self, runner: &dyn CommandRunner) -> CliResult<EngineDetection> {
        ensure_dir_0700(&self.paths.root)?;
        ensure_dir_0700(&self.paths.runtime_dir())?;
        ensure_dir_0700(&self.paths.native_bin_dir())?;
        ensure_dir_0700(&self.paths.native_data_dir())?;
        ensure_dir_0700(&self.paths.native_assets_dir())?;
        ensure_dir_0700(&self.paths.native_os_sandbox_root())?;
        ensure_dir_0700(&self.paths.native_run_dir())?;
        ensure_dir_0700(&self.paths.logs_dir())?;
        self.detect(runner)
    }

    fn stop(&self, runner: &dyn CommandRunner) -> CliResult<()> {
        stop_native_stack(&self.paths, &BTreeMap::new(), &BTreeMap::new(), runner)
    }

    fn remove(&self, runner: &dyn CommandRunner, purge_data: bool) -> CliResult<()> {
        let _ = self.stop(runner);
        if purge_data {
            if self.paths.runtime_dir().is_dir() {
                let _ = std::fs::remove_dir_all(self.paths.runtime_dir());
            }
            if self.paths.native_data_dir().is_dir() {
                let _ = std::fs::remove_dir_all(self.paths.native_data_dir());
            }
        }
        Ok(())
    }

    fn docker_command(&self, args: &[String]) -> CommandSpec {
        // NativeEngine does not run Docker; kept only to satisfy the EngineProvider trait.
        CommandSpec::new("false").args(args.iter().cloned())
    }

    fn loopback_proxy_host(&self, _runner: &dyn CommandRunner) -> String {
        "127.0.0.1".to_owned()
    }
}

/// Resolve the native `botseat-daemon` executable path:
/// 1. Explicit `BOTSEAT_DAEMON_BIN` in process/CLI env
/// 2. Sibling of the currently running `botseat` binary (`botseat-daemon[.exe]`)
/// 3. `<install_dir>/runtime/bin/botseat-daemon[.exe]`
/// 4. System `PATH`
pub fn resolve_native_daemon_bin(
    paths: &InstallationPaths,
    env: &BTreeMap<String, String>,
) -> Option<PathBuf> {
    let bin_name = if cfg!(windows) {
        "botseat-daemon.exe"
    } else {
        "botseat-daemon"
    };

    if let Some(explicit) = env
        .get("BOTSEAT_DAEMON_BIN")
        .cloned()
        .or_else(|| std::env::var("BOTSEAT_DAEMON_BIN").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }

    let managed = paths.native_daemon_bin();
    if managed.is_file() {
        return Some(managed);
    }

    find_in_path(bin_name, env)
}

/// Resolve a native PostgreSQL 17 `bin` directory containing `initdb` and `pg_ctl`:
/// 1. Explicit `BOTSEAT_POSTGRES_BIN_DIR`
/// 2. `<install_dir>/runtime/postgres/bin` (portable managed PG17)
/// 3. Standard platform PostgreSQL 17 installation paths (Homebrew / Postgres.app / Windows)
/// 4. System `PATH`
pub fn resolve_native_postgres_bin_dir(
    paths: &InstallationPaths,
    env: &BTreeMap<String, String>,
) -> Option<PathBuf> {
    let pg_ctl_name = if cfg!(windows) {
        "pg_ctl.exe"
    } else {
        "pg_ctl"
    };
    let initdb_name = if cfg!(windows) {
        "initdb.exe"
    } else {
        "initdb"
    };

    let has_tools = |dir: &Path| dir.join(pg_ctl_name).is_file() && dir.join(initdb_name).is_file();

    if let Some(explicit) = env
        .get("BOTSEAT_POSTGRES_BIN_DIR")
        .cloned()
        .or_else(|| std::env::var("BOTSEAT_POSTGRES_BIN_DIR").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(explicit);
        if has_tools(&p) {
            return Some(p);
        }
    }

    let managed = paths.native_postgres_bin_dir();
    if has_tools(&managed) {
        return Some(managed);
    }

    let standard_dirs: &[&str] = if cfg!(target_os = "macos") {
        &[
            "/opt/homebrew/opt/postgresql@17/bin",
            "/usr/local/opt/postgresql@17/bin",
            "/Applications/Postgres.app/Contents/Versions/17/bin",
            "/Library/PostgreSQL/17/bin",
        ]
    } else if cfg!(target_os = "windows") {
        &[
            r"C:\Program Files\PostgreSQL\17\bin",
            r"C:\Program Files\PostgreSQL\17\pgsql\bin",
        ]
    } else {
        &[
            "/usr/lib/postgresql/17/bin",
            "/usr/libexec/postgresql17",
            "/usr/pgsql-17/bin",
        ]
    };

    for dir in standard_dirs {
        let p = Path::new(dir);
        if has_tools(p) {
            return Some(p.to_path_buf());
        }
    }

    if let Some(pg_ctl_path) = find_in_path(pg_ctl_name, env)
        && let Some(parent) = pg_ctl_path.parent()
        && has_tools(parent)
    {
        return Some(parent.to_path_buf());
    }

    None
}

fn find_in_path(binary: &str, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let raw_path = env
        .get("PATH")
        .cloned()
        .or_else(|| std::env::var("PATH").ok())?;
    for dir in std::env::split_paths(&raw_path) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn pick_free_loopback_port(preferred: Option<u16>) -> CliResult<u16> {
    if let Some(p) = preferred
        && p >= 1024
        && TcpListener::bind(("127.0.0.1", p)).is_ok()
    {
        return Ok(p);
    }
    for port in DEFAULT_NATIVE_PG_PORT_START..=DEFAULT_NATIVE_PG_PORT_END {
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return Ok(port);
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| {
        CliError::new(
            DeployErrorCode::PortInUse,
            format!("Unable to allocate a free loopback port for local PostgreSQL 17: {e}"),
        )
    })?;
    Ok(listener.local_addr()?.port())
}

/// Ensure PostgreSQL 17 is ready for a native installation, returning the effective `DATABASE_URL`
/// and updating `file_env` with `DATABASE_URL` / `BOTSEAT_NATIVE_PG_PORT` / `BOTSEAT_NATIVE_PG_MANAGED`.
pub fn ensure_native_postgres_ready(
    paths: &InstallationPaths,
    file_env: &mut BTreeMap<String, String>,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
) -> CliResult<String> {
    // 1. External DATABASE_URL configured and NOT managed locally -> use directly without touching local PGDATA.
    let is_managed_pg = file_env
        .get("BOTSEAT_NATIVE_PG_MANAGED")
        .map(String::as_str)
        == Some("1");
    let explicit_external = file_env
        .get("DATABASE_URL")
        .or_else(|| process_env.get("DATABASE_URL"))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    if !is_managed_pg && let Some(url) = explicit_external {
        file_env.insert("DATABASE_URL".to_owned(), url.clone());
        return Ok(url);
    }

    let pg_bin = resolve_native_postgres_bin_dir(paths, process_env).ok_or_else(|| {
        CliError::new(
            DeployErrorCode::EngineUnavailable,
            "Native installation requires PostgreSQL 17 (`initdb`/`pg_ctl`) or an external `DATABASE_URL`. Install PostgreSQL 17 (e.g. `brew install postgresql@17` on macOS or PostgreSQL 17 installer on Windows) or pass `BOTSEAT_POSTGRES_BIN_DIR` / `DATABASE_URL`.",
        )
    })?;

    ensure_dir_0700(&paths.native_data_dir())?;
    ensure_dir_0700(&paths.native_run_dir())?;
    ensure_dir_0700(&paths.native_pg_socket_dir())?;
    ensure_dir_0700(&paths.logs_dir())?;

    let pgdata = paths.native_pgdata_dir();
    let pg_password = file_env
        .get("POSTGRES_PASSWORD")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| "botseat_native_local_pg17".to_owned());
    file_env.insert("POSTGRES_PASSWORD".to_owned(), pg_password.clone());

    let pg_port = if let Some(existing_port) = file_env
        .get("BOTSEAT_NATIVE_PG_PORT")
        .and_then(|s| s.parse::<u16>().ok())
    {
        existing_port
    } else {
        pick_free_loopback_port(Some(DEFAULT_NATIVE_PG_PORT_START))?
    };

    let initdb_bin = pg_bin.join(if cfg!(windows) {
        "initdb.exe"
    } else {
        "initdb"
    });
    let pg_ctl_bin = pg_bin.join(if cfg!(windows) {
        "pg_ctl.exe"
    } else {
        "pg_ctl"
    });
    let pg_isready_bin = pg_bin.join(if cfg!(windows) {
        "pg_isready.exe"
    } else {
        "pg_isready"
    });
    let createdb_bin = pg_bin.join(if cfg!(windows) {
        "createdb.exe"
    } else {
        "createdb"
    });

    // 2. Initialize PGDATA idempotently when `PG_VERSION` does not exist.
    if !pgdata.join("PG_VERSION").is_file() {
        ensure_dir_0700(&pgdata)?;
        let pwfile = paths.native_run_dir().join(".pg-init-pw");
        write_atomic_0600(&pwfile, format!("{pg_password}\n").as_bytes())?;
        let out = runner.run(
            &CommandSpec::new(initdb_bin.display().to_string())
                .args([
                    "-D",
                    &pgdata.display().to_string(),
                    "-U",
                    NATIVE_PG_USER,
                    "-A",
                    "scram-sha-256",
                    "--pwfile",
                    &pwfile.display().to_string(),
                    "--encoding=UTF8",
                    "--no-locale",
                ])
                .timeout(Some(Duration::from_secs(60))),
        );
        let _ = std::fs::remove_file(&pwfile);
        let out = out?;
        if !out.success() {
            return Err(CliError::new(
                DeployErrorCode::StackStartFailed,
                format!(
                    "Failed to initialize local PostgreSQL 17 cluster: {}",
                    out.stderr.trim()
                ),
            ));
        }
    }

    // 3. Check if already running; otherwise start on loopback port.
    let status_out = runner.run(
        &CommandSpec::new(pg_ctl_bin.display().to_string())
            .args(["-D", &pgdata.display().to_string(), "status"])
            .timeout(Some(Duration::from_secs(10))),
    )?;
    if !status_out.success() {
        let mut pg_opts = format!("-h 127.0.0.1 -p {pg_port}");
        if cfg!(unix) {
            let sock_dir = safe_unix_pg_socket_dir(paths)?;
            let escaped = sock_dir.display().to_string().replace('\'', "'\\''");
            pg_opts.push_str(&format!(" -k '{escaped}'"));
        }
        let start_out = runner.run(
            &CommandSpec::new(pg_ctl_bin.display().to_string())
                .args([
                    "-D",
                    &pgdata.display().to_string(),
                    "-l",
                    &paths.native_postgres_log_file().display().to_string(),
                    "-w",
                    "-t",
                    "30",
                    "-o",
                    &pg_opts,
                    "start",
                ])
                .timeout(Some(Duration::from_secs(45))),
        )?;
        if !start_out.success() {
            return Err(CliError::new(
                DeployErrorCode::StackStartFailed,
                format!(
                    "Failed to start local PostgreSQL 17: {}",
                    start_out.stderr.trim()
                ),
            ));
        }
    }

    // 4. Verify readiness and ensure database `botseat` exists.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let ready = runner.run(
            &CommandSpec::new(pg_isready_bin.display().to_string())
                .args([
                    "-h",
                    "127.0.0.1",
                    "-p",
                    &pg_port.to_string(),
                    "-U",
                    NATIVE_PG_USER,
                ])
                .timeout(Some(Duration::from_secs(5))),
        )?;
        if ready.success() {
            break;
        }
        if Instant::now() >= deadline {
            return Err(CliError::new(
                DeployErrorCode::HealthTimeout,
                "Local PostgreSQL 17 started but did not become ready within 15s.",
            ));
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    // Idempotent `createdb` (ignores "already exists").
    let _ = runner.run(
        &CommandSpec::new(createdb_bin.display().to_string())
            .args([
                "-h",
                "127.0.0.1",
                "-p",
                &pg_port.to_string(),
                "-U",
                NATIVE_PG_USER,
                NATIVE_PG_DB,
            ])
            .env("PGPASSWORD", pg_password.clone())
            .timeout(Some(Duration::from_secs(15))),
    );

    let db_url =
        format!("postgres://{NATIVE_PG_USER}:{pg_password}@127.0.0.1:{pg_port}/{NATIVE_PG_DB}");
    file_env.insert("DATABASE_URL".to_owned(), db_url.clone());
    file_env.insert("BOTSEAT_NATIVE_PG_PORT".to_owned(), pg_port.to_string());
    file_env.insert("BOTSEAT_NATIVE_PG_MANAGED".to_owned(), "1".to_owned());
    Ok(db_url)
}

/// Start native `botseat-daemon` detached in the background and write its PID file.
pub fn start_native_daemon(
    paths: &InstallationPaths,
    file_env: &BTreeMap<String, String>,
    process_env: &BTreeMap<String, String>,
) -> CliResult<u32> {
    if let Some(pid) = native_daemon_running_pid(paths) {
        return Ok(pid);
    }

    let daemon_bin = resolve_native_daemon_bin(paths, process_env).ok_or_else(|| {
        CliError::new(
            DeployErrorCode::EngineUnavailable,
            "Native `botseat-daemon` binary not found next to `botseat`, under `<install_dir>/runtime/bin/`, or in PATH. Set `BOTSEAT_DAEMON_BIN` or place `botseat-daemon` alongside `botseat`.",
        )
    })?;

    ensure_dir_0700(&paths.native_run_dir())?;
    ensure_dir_0700(&paths.logs_dir())?;
    ensure_dir_0700(&paths.native_assets_dir())?;
    ensure_dir_0700(&paths.native_os_sandbox_root())?;

    let log_file = open_log_file_0600(&paths.native_daemon_log_file())?;
    let log_err = log_file.try_clone()?;

    let api_port = file_env
        .get("BOTSEAT_API_PORT")
        .or_else(|| file_env.get("BOTSEAT_PORT"))
        .map(String::as_str)
        .unwrap_or("8787");
    let bind_host = file_env
        .get("BOTSEAT_BIND_HOST")
        .or_else(|| file_env.get("BOTSEAT_SERVER_HOST"))
        .map(String::as_str)
        .unwrap_or("127.0.0.1");

    let mut cmd = StdCommand::new(&daemon_bin);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err))
        .current_dir(&paths.root);

    for (k, v) in file_env {
        cmd.env(k, v);
    }
    cmd.env("BOTSEAT_SERVER_HOST", bind_host)
        .env("BOTSEAT_PORT", api_port)
        .env(
            "BOTSEAT_ASSET_DIR",
            paths.native_assets_dir().display().to_string(),
        )
        .env(
            "BOTSEAT_OS_SANDBOX_WORKSPACE_ROOT",
            file_env
                .get("BOTSEAT_OS_SANDBOX_WORKSPACE_ROOT")
                .cloned()
                .unwrap_or_else(|| paths.native_os_sandbox_root().display().to_string()),
        )
        .env("BOTSEAT_DAEMON_ROLE", "all");

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid()` detaches daemon from CLI controlling terminal cleanly.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }

    let child = cmd.spawn().map_err(|e| {
        CliError::new(
            DeployErrorCode::StackStartFailed,
            format!(
                "Failed to spawn native botseat-daemon '{}': {e}",
                daemon_bin.display()
            ),
        )
    })?;
    let pid = child.id();
    write_atomic_0600(
        &paths.native_daemon_pid_file(),
        format!("{pid}\n").as_bytes(),
    )?;
    Ok(pid)
}

/// Run `botseat-daemon owner-credentials` natively (stdin-only, zero Docker).
pub fn run_native_owner_credentials(
    paths: &InstallationPaths,
    file_env: &BTreeMap<String, String>,
    process_env: &BTreeMap<String, String>,
    stdin_bytes: Vec<u8>,
    runner: &dyn CommandRunner,
) -> CliResult<crate::process::CommandOutput> {
    let daemon_bin = resolve_native_daemon_bin(paths, process_env).ok_or_else(|| {
        CliError::new(
            DeployErrorCode::OwnerCreateFailed,
            "Native `botseat-daemon` binary not found for owner-credentials setup.",
        )
    })?;

    let mut spec = CommandSpec::new(daemon_bin.display().to_string())
        .args(["owner-credentials"])
        .cwd(paths.root.clone())
        .timeout(Some(Duration::from_secs(30)));
    for (k, v) in file_env {
        spec = spec.env(k.clone(), v.clone());
    }
    spec.stdin = Some(stdin_bytes);
    runner.run(&spec)
}

/// Stop native `botseat-daemon` (graceful SIGTERM -> SIGKILL fallback) and managed local PG17.
pub fn stop_native_stack(
    paths: &InstallationPaths,
    file_env: &BTreeMap<String, String>,
    process_env: &BTreeMap<String, String>,
    runner: &dyn CommandRunner,
) -> CliResult<()> {
    stop_native_daemon_only(paths)?;

    let pgdata = paths.native_pgdata_dir();
    if pgdata.join("PG_VERSION").is_file()
        && let Some(pg_bin) = resolve_native_postgres_bin_dir(paths, process_env)
    {
        let pg_ctl = pg_bin.join(if cfg!(windows) {
            "pg_ctl.exe"
        } else {
            "pg_ctl"
        });
        let _ = runner.run(
            &CommandSpec::new(pg_ctl.display().to_string())
                .args(["-D", &pgdata.display().to_string(), "-m", "fast", "stop"])
                .timeout(Some(Duration::from_secs(30))),
        );
    }
    let _ = file_env;
    Ok(())
}

/// Gracefully stop ONLY the native `botseat-daemon` process (used by `restart`).
pub fn stop_native_daemon_only(paths: &InstallationPaths) -> CliResult<()> {
    let pid_file = paths.native_daemon_pid_file();
    if let Some(pid) = native_daemon_running_pid(paths) {
        terminate_pid_gracefully(pid, Duration::from_secs(15));
    }
    if pid_file.is_file() {
        let _ = std::fs::remove_file(&pid_file);
    }
    Ok(())
}

/// Check read-only whether the persisted native daemon PID is currently alive.
pub fn native_daemon_running_pid(paths: &InstallationPaths) -> Option<u32> {
    let raw = std::fs::read_to_string(paths.native_daemon_pid_file()).ok()?;
    let pid: u32 = raw.trim().parse().ok()?;
    if pid > 0 && is_pid_alive(pid) {
        Some(pid)
    } else {
        None
    }
}

/// Read the last `tail` lines from `<install_dir>/logs/daemon.log`.
pub fn read_native_daemon_logs(paths: &InstallationPaths, tail: usize) -> CliResult<String> {
    let log_path = paths.native_daemon_log_file();
    if !log_path.is_file() {
        return Ok(String::new());
    }
    let content = std::fs::read_to_string(&log_path)?;
    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(tail);
    Ok(lines[start..].join("\n"))
}

fn open_log_file_0600(path: &Path) -> CliResult<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    Ok(opts.open(path)?)
}

fn is_pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        if let Ok(p) = i32::try_from(pid)
            && p > 0
        {
            // SAFETY: signal 0 checks process existence without sending a signal.
            let rc = unsafe { libc::kill(p, 0) };
            return rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        }
        false
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = StdCommand::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output();
        match out {
            Ok(o) if o.status.success() => {
                let s = String::from_utf8_lossy(&o.stdout);
                let needle = format!(",\"{pid}\",");
                s.lines().any(|line| line.contains(&needle))
            }
            _ => false,
        }
    }
}

fn safe_unix_pg_socket_dir(paths: &InstallationPaths) -> CliResult<PathBuf> {
    let preferred = paths.native_pg_socket_dir();
    let s = preferred.display().to_string();
    // macOS/Unix sun_path limit is ~104 bytes and `postgres -o` splits unquoted whitespace.
    if s.len() <= 90 && !s.chars().any(char::is_whitespace) {
        ensure_dir_0700(&preferred)?;
        return Ok(preferred);
    }
    use sha2::{Digest, Sha256};
    let hash = hex::encode(Sha256::digest(s.as_bytes()));
    let short_dir = std::env::temp_dir().join(format!("bs-pg-{}", &hash[..12]));
    ensure_dir_0700(&short_dir)?;
    Ok(short_dir)
}

fn terminate_pid_gracefully(pid: u32, grace: Duration) {
    #[cfg(unix)]
    {
        if let Ok(p) = i32::try_from(pid)
            && p > 0
        {
            unsafe {
                let _ = libc::kill(p, libc::SIGTERM);
            }
            let deadline = Instant::now() + grace;
            while Instant::now() < deadline {
                if !is_pid_alive(pid) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            unsafe {
                let _ = libc::kill(p, libc::SIGKILL);
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = grace;
        let _ = StdCommand::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_paths_and_log_tail_work() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = InstallationPaths::new(tmp.path().to_path_buf());
        std::fs::create_dir_all(paths.logs_dir()).unwrap();
        std::fs::write(
            paths.native_daemon_log_file(),
            "line1\nline2\nline3\nline4\n",
        )
        .unwrap();
        let tailed = read_native_daemon_logs(&paths, 2).unwrap();
        assert_eq!(tailed, "line3\nline4");
    }
}
