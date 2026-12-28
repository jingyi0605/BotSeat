//! Subprocess execution abstraction (`CommandRunner`) with operation-specific timeouts,
//! native streaming stdio passthrough (`run_inherit`), stdin piping, env sanitization,
//! detached background spawn (Unix `setsid` / Windows `CREATE_NO_WINDOW | DETACHED_PROCESS`),
//! and deterministic mock support.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::errors::{CliError, CliResult, DeployErrorCode};

/// Operation-specific subprocess timeout constants (P1-1: never one-size-fits-all 60s).
pub const TIMEOUT_READONLY_PROBE: Duration = Duration::from_secs(15);
pub const TIMEOUT_COMPOSE_STOP_60: Duration = Duration::from_secs(75);
pub const TIMEOUT_COMPOSE_STOP_30: Duration = Duration::from_secs(45);
pub const TIMEOUT_COMPOSE_UP_WAIT: Duration = Duration::from_secs(240);
pub const TIMEOUT_COMPOSE_PULL: Duration = Duration::from_secs(1800);
pub const TIMEOUT_COMPOSE_DOWN: Duration = Duration::from_secs(120);

/// Suffix Linux appends to `/proc/self/exe` once the running binary was replaced or removed.
const LINUX_DELETED_EXE_SUFFIX: &str = " (deleted)";

/// Resolve the path of the running `botseat` binary for re-spawning itself.
///
/// On Linux `std::env::current_exe()` reads `/proc/self/exe`, which turns into
/// `<path> (deleted)` after an update promotes a new CLI binary over the running one; spawning
/// that literal path fails with `ENOENT`. Strip the marker so callers launch the binary that now
/// lives at the original install path.
pub fn current_exe_path() -> std::io::Result<PathBuf> {
    std::env::current_exe().map(strip_deleted_exe_suffix)
}

fn strip_deleted_exe_suffix(path: PathBuf) -> PathBuf {
    if path.exists() {
        return path;
    }
    match path
        .to_str()
        .and_then(|s| s.strip_suffix(LINUX_DELETED_EXE_SUFFIX))
    {
        Some(stripped) => PathBuf::from(stripped),
        None => path,
    }
}

/// Whether the kernel reports that the running binary was replaced on disk (Linux only).
pub fn running_exe_deleted() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link("/proc/self/exe").is_ok_and(|p| {
            p.to_str()
                .is_some_and(|s| s.ends_with(LINUX_DELETED_EXE_SUFFIX))
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Reap a detached child if it has already exited so it does not linger as a zombie
/// (a zombie still answers `kill(pid, 0)` and would look alive). No-op for non-children.
pub fn reap_exited_child(pid: u32) {
    #[cfg(unix)]
    {
        if pid == 0 {
            return;
        }
        let mut status: libc::c_int = 0;
        // SAFETY: non-blocking waitpid on a specific pid; ECHILD for non-children is ignored.
        unsafe {
            libc::waitpid(pid as libc::pid_t, &mut status, libc::WNOHANG);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

/// Specification for executing a subprocess.
#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
    pub env_remove: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    /// `None` means no timeout (appropriate for streaming commands or long maintenance tasks);
    /// callers set operation-specific timeouts explicitly.
    pub timeout: Option<Duration>,
}

impl CommandSpec {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
            env_remove: Vec::new(),
            stdin: None,
            timeout: None,
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn cwd(mut self, cwd: PathBuf) -> Self {
        self.cwd = Some(cwd);
        self
    }

    pub fn env(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.env.insert(key.into(), val.into());
        self
    }

    pub fn env_remove(mut self, key: impl Into<String>) -> Self {
        self.env_remove.push(key.into());
        self
    }

    pub fn stdin(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(data.into());
        self
    }

    pub fn timeout(mut self, timeout: Option<Duration>) -> Self {
        self.timeout = timeout;
        self
    }
}

/// Captured subprocess execution result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    pub fn ok(stdout: impl Into<String>) -> Self {
        Self {
            status: 0,
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }

    pub fn fail(status: i32, stderr: impl Into<String>) -> Self {
        Self {
            status,
            stdout: String::new(),
            stderr: stderr.into(),
        }
    }

    pub fn success(&self) -> bool {
        self.status == 0
    }
}

/// Abstraction over all external OS commands so 100% of CLI workflows are unit/integration testable.
pub trait CommandRunner: Send + Sync {
    /// Execute a subprocess and capture stdout/stderr.
    fn run(&self, spec: &CommandSpec) -> CliResult<CommandOutput>;

    /// Execute a subprocess with native inherited stdio (zero UTF-8 lossy decoding, forwards stdin,
    /// no forced 60s timeout) — used by `logs -f` and `engine docker -- <args...>`.
    fn run_inherit(&self, spec: &CommandSpec) -> CliResult<i32>;

    /// Spawn a detached background process surviving terminal/parent exit and return its PID.
    fn spawn_detached(&self, spec: &CommandSpec, log_file: &Path) -> CliResult<u32>;

    /// Whether `spawn_detached` spawns a real independent OS worker (true for `SystemCommandRunner`).
    fn supports_detached_worker(&self) -> bool {
        false
    }
}

/// Production OS command runner backed by `std::process::Command`.
#[derive(Debug, Default, Clone)]
pub struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn run(&self, spec: &CommandSpec) -> CliResult<CommandOutput> {
        use std::io::{Read, Write};

        let mut cmd = std::process::Command::new(&spec.program);
        cmd.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        for key in &spec.env_remove {
            cmd.env_remove(key);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        cmd.stdin(if spec.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                CliError::new(
                    DeployErrorCode::EngineUnavailable,
                    format!("Command `{}` not found: {e}", spec.program),
                )
            } else {
                CliError::unknown(format!("Failed to spawn `{}`: {e}", spec.program))
            }
        })?;

        if let Some(input) = &spec.stdin
            && let Some(mut stdin_pipe) = child.stdin.take()
        {
            stdin_pipe.write_all(input)?;
        }

        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let stdout_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(ref mut r) = stdout_pipe {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        });
        let stderr_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(ref mut r) = stderr_pipe {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        });

        let status = if let Some(limit) = spec.timeout {
            let deadline = std::time::Instant::now() + limit;
            loop {
                match child.try_wait()? {
                    Some(st) => break st,
                    None => {
                        if std::time::Instant::now() >= deadline {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err(CliError::new(
                                DeployErrorCode::HealthTimeout,
                                format!(
                                    "Command `{}` timed out after {}s",
                                    spec.program,
                                    limit.as_secs()
                                ),
                            ));
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        } else {
            child.wait()?
        };

        let stdout_bytes = stdout_handle.join().unwrap_or_default();
        let stderr_bytes = stderr_handle.join().unwrap_or_default();

        Ok(CommandOutput {
            status: status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
            stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        })
    }

    fn run_inherit(&self, spec: &CommandSpec) -> CliResult<i32> {
        let mut cmd = std::process::Command::new(&spec.program);
        cmd.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        for key in &spec.env_remove {
            cmd.env_remove(key);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        cmd.stdin(Stdio::inherit());
        cmd.stdout(Stdio::inherit());
        cmd.stderr(Stdio::inherit());

        let status = cmd.status().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                CliError::new(
                    DeployErrorCode::EngineUnavailable,
                    format!("Command `{}` not found: {e}", spec.program),
                )
            } else {
                CliError::unknown(format!("Failed to execute `{}`: {e}", spec.program))
            }
        })?;
        Ok(status.code().unwrap_or(1))
    }

    fn spawn_detached(&self, spec: &CommandSpec, log_file: &Path) -> CliResult<u32> {
        let file = crate::config::atomic::open_append_0600(log_file)?;
        let err_file = file.try_clone()?;

        let mut cmd = std::process::Command::new(&spec.program);
        cmd.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            cmd.current_dir(cwd);
        }
        for key in &spec.env_remove {
            cmd.env_remove(key);
        }
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::from(file));
        cmd.stderr(Stdio::from(err_file));

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Start a new session so background worker survives parent terminal/app exit or SIGKILL.
            unsafe {
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW);
        }

        let child = cmd
            .spawn()
            .map_err(|e| CliError::unknown(format!("Failed to spawn background worker: {e}")))?;
        Ok(child.id())
    }

    fn supports_detached_worker(&self) -> bool {
        true
    }
}

/// Recorded command call for assertions in tests.
#[derive(Debug, Clone)]
pub struct RecordedCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub env_remove: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
    pub inherited_stdio: bool,
}

type MockHandler = Arc<dyn Fn(&CommandSpec) -> CliResult<CommandOutput> + Send + Sync>;

/// Deterministic mock `CommandRunner` usable in unit and integration tests.
#[derive(Clone, Default)]
pub struct MockCommandRunner {
    recorded: Arc<Mutex<Vec<RecordedCommand>>>,
    queue: Arc<Mutex<VecDeque<CliResult<CommandOutput>>>>,
    handler: Arc<Mutex<Option<MockHandler>>>,
    next_detached_pid: Arc<Mutex<u32>>,
}

impl MockCommandRunner {
    pub fn new() -> Self {
        Self {
            next_detached_pid: Arc::new(Mutex::new(42_000)),
            ..Self::default()
        }
    }

    pub fn push_output(&self, out: CommandOutput) {
        self.queue.lock().unwrap().push_back(Ok(out));
    }

    pub fn push_error(&self, err: CliError) {
        self.queue.lock().unwrap().push_back(Err(err));
    }

    pub fn set_handler<F>(&self, f: F)
    where
        F: Fn(&CommandSpec) -> CliResult<CommandOutput> + Send + Sync + 'static,
    {
        *self.handler.lock().unwrap() = Some(Arc::new(f));
    }

    pub fn recorded(&self) -> Vec<RecordedCommand> {
        self.recorded.lock().unwrap().clone()
    }
}

impl CommandRunner for MockCommandRunner {
    fn run(&self, spec: &CommandSpec) -> CliResult<CommandOutput> {
        self.recorded.lock().unwrap().push(RecordedCommand {
            program: spec.program.clone(),
            args: spec.args.clone(),
            env: spec.env.clone(),
            env_remove: spec.env_remove.clone(),
            stdin: spec.stdin.clone(),
            timeout: spec.timeout,
            inherited_stdio: false,
        });
        if let Some(next) = self.queue.lock().unwrap().pop_front() {
            return next;
        }
        if let Some(handler) = self.handler.lock().unwrap().clone() {
            return handler(spec);
        }
        Ok(CommandOutput::ok(""))
    }

    fn run_inherit(&self, spec: &CommandSpec) -> CliResult<i32> {
        self.recorded.lock().unwrap().push(RecordedCommand {
            program: spec.program.clone(),
            args: spec.args.clone(),
            env: spec.env.clone(),
            env_remove: spec.env_remove.clone(),
            stdin: spec.stdin.clone(),
            timeout: spec.timeout,
            inherited_stdio: true,
        });
        if let Some(next) = self.queue.lock().unwrap().pop_front() {
            return next.map(|o| o.status);
        }
        if let Some(handler) = self.handler.lock().unwrap().clone() {
            return handler(spec).map(|o| o.status);
        }
        Ok(0)
    }

    fn spawn_detached(&self, spec: &CommandSpec, _log_file: &Path) -> CliResult<u32> {
        self.recorded.lock().unwrap().push(RecordedCommand {
            program: spec.program.clone(),
            args: spec.args.clone(),
            env: spec.env.clone(),
            env_remove: spec.env_remove.clone(),
            stdin: spec.stdin.clone(),
            timeout: spec.timeout,
            inherited_stdio: false,
        });
        let mut pid = self.next_detached_pid.lock().unwrap();
        *pid += 1;
        Ok(*pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_linux_deleted_marker_from_replaced_exe_path() {
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join("botseat");
        let stale = PathBuf::from(format!("{} (deleted)", installed.display()));
        assert_eq!(strip_deleted_exe_suffix(stale), installed);
        // Existing paths are returned untouched.
        std::fs::write(&installed, b"bin").unwrap();
        assert_eq!(strip_deleted_exe_suffix(installed.clone()), installed);
    }

    #[cfg(unix)]
    #[test]
    fn reaps_exited_detached_child_so_it_no_longer_looks_alive() {
        let child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        std::mem::forget(child);
        std::thread::sleep(Duration::from_millis(300));
        // An unreaped zombie still answers kill(pid, 0).
        assert!(crate::guards::lock::is_pid_alive(pid));
        reap_exited_child(pid);
        assert!(!crate::guards::lock::is_pid_alive(pid));
    }
}
