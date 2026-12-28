//! Real PTY background shell manager with timeout promotion, `AwaitShell` deduplication
//! & multiline regex pattern waiting, durable JSON receipts for restart safety,
//! quiet revival notifications, and per-bot / per-run process-group teardown (`FP-049`).

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use botseat_core::sandbox::{
    MAX_AWAIT_SHELL_BLOCK_MS, SandboxAwaitShellResponse, SandboxShellCompletion,
};
use chrono::Utc;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast};
use uuid::Uuid;

/// Maximum captured output per shell session (2 MiB) to bound memory.
const MAX_SHELL_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
/// Maximum persisted output tail inside durable JSON receipt (64 KiB).
const MAX_PERSISTED_OUTPUT_BYTES: usize = 64 * 1024;
/// Maximum output tail included in a quiet revival summary (4 KiB).
const MAX_REVIVAL_TAIL_BYTES: usize = 4096;
/// Maximum regex match string returned by `AwaitShell`.
const MAX_REGEX_MATCH_CHARS: usize = 1000;
/// Maximum retained terminal+notified shell receipts.
const MAX_COMPLETED_JOBS: usize = 256;
/// Retention window for completed+notified shell receipts (24h).
const RETENTION_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellExecResult {
    pub shell_id: String,
    pub status: String,
    pub exit_code: Option<i32>,
    pub output: String,
    #[serde(default)]
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietRevivalEvent {
    pub bot_id: String,
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    pub shell_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub status: String,
    pub exit_code: Option<i32>,
    pub output_tail: String,
    #[serde(default)]
    pub elapsed_ms: u64,
}

impl QuietRevivalEvent {
    pub fn to_completion(&self) -> SandboxShellCompletion {
        SandboxShellCompletion {
            bot_id: self.bot_id.clone(),
            run_id: self.run_id.clone(),
            channel_id: self.channel_id.clone(),
            shell_id: self.shell_id.clone(),
            command: self.command.clone(),
            status: self.status.clone(),
            exit_code: self.exit_code,
            output_tail: self.output_tail.clone(),
            elapsed_ms: self.elapsed_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AwaitShellError {
    NotFound(String),
    InvalidPattern(String),
}

impl std::fmt::Display for AwaitShellError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(m) | Self::InvalidPattern(m) => f.write_str(m),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ShellState {
    Running,
    Completed,
    Failed,
    Stopped,
}

impl ShellState {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    const fn is_terminal(&self) -> bool {
        !matches!(self, Self::Running)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShellJobReceipt {
    shell_id: String,
    bot_id: String,
    run_id: Option<String>,
    channel_id: Option<String>,
    command: String,
    title: Option<String>,
    boot_id: String,
    state: ShellState,
    exit_code: Option<i32>,
    output: String,
    started_at_ms: i64,
    finished_at_ms: Option<i64>,
    background: bool,
    notified: bool,
    manually_stopped: bool,
}

struct ShellEntry {
    shell_id: String,
    bot_id: String,
    run_id: Option<String>,
    channel_id: Option<String>,
    command: String,
    title: Option<String>,
    boot_id: String,
    state: ShellState,
    exit_code: Option<i32>,
    output: String,
    started_at_ms: i64,
    finished_at_ms: Option<i64>,
    background: bool,
    notified: bool,
    manually_stopped: bool,
    active_awaiters: usize,
    kill_tx: Option<std::sync::mpsc::Sender<()>>,
    done_notify: Arc<Notify>,
    output_notify: Arc<Notify>,
}

impl ShellEntry {
    fn elapsed_ms(&self) -> u64 {
        let end = self
            .finished_at_ms
            .unwrap_or_else(|| Utc::now().timestamp_millis());
        end.saturating_sub(self.started_at_ms).max(0) as u64
    }

    fn output_tail(&self, max_bytes: usize) -> String {
        tail_utf8(&self.output, max_bytes).to_owned()
    }

    fn summary_label(&self) -> String {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(self.command.as_str())
            .chars()
            .take(400)
            .collect()
    }

    fn to_receipt(&self) -> ShellJobReceipt {
        ShellJobReceipt {
            shell_id: self.shell_id.clone(),
            bot_id: self.bot_id.clone(),
            run_id: self.run_id.clone(),
            channel_id: self.channel_id.clone(),
            command: self.command.chars().take(4000).collect(),
            title: self.title.clone(),
            boot_id: self.boot_id.clone(),
            state: self.state,
            exit_code: self.exit_code,
            output: self.output_tail(MAX_PERSISTED_OUTPUT_BYTES),
            started_at_ms: self.started_at_ms,
            finished_at_ms: self.finished_at_ms,
            background: self.background,
            notified: self.notified,
            manually_stopped: self.manually_stopped,
        }
    }

    fn to_revival_event(&self) -> QuietRevivalEvent {
        QuietRevivalEvent {
            bot_id: self.bot_id.clone(),
            run_id: self.run_id.clone(),
            channel_id: self.channel_id.clone(),
            shell_id: self.shell_id.clone(),
            command: Some(self.summary_label()),
            status: self.state.as_str().to_owned(),
            exit_code: self.exit_code,
            output_tail: self.output_tail(MAX_REVIVAL_TAIL_BYTES),
            elapsed_ms: self.elapsed_ms(),
        }
    }

    fn is_eligible_for_revival(&self) -> bool {
        self.background
            && !self.manually_stopped
            && !self.notified
            && self.active_awaiters == 0
            && self.state.is_terminal()
    }
}

fn tail_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len().saturating_sub(max_bytes);
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

fn truncate_regex_match(matched: &str) -> String {
    let count = matched.chars().count();
    if count <= MAX_REGEX_MATCH_CHARS {
        return matched.to_owned();
    }
    let head: String = matched.chars().take(500).collect();
    let tail: String = matched.chars().skip(count.saturating_sub(500)).collect();
    format!("{head}...{tail}")
}

fn is_safe_shell_id(shell_id: &str) -> bool {
    !shell_id.is_empty()
        && shell_id.len() <= 128
        && shell_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn persist_receipt(dir: Option<&Path>, entry: &ShellEntry) {
    let Some(dir) = dir else {
        return;
    };
    if !is_safe_shell_id(&entry.shell_id) {
        return;
    }
    let _ = fs::create_dir_all(dir);
    let receipt = entry.to_receipt();
    let Ok(bytes) = serde_json::to_vec(&receipt) else {
        return;
    };
    let final_path = dir.join(format!("{}.json", entry.shell_id));
    let tmp_path = dir.join(format!(
        "{}.{}.{}.tmp",
        entry.shell_id,
        std::process::id(),
        Uuid::now_v7().simple()
    ));
    if fs::write(&tmp_path, bytes).is_ok() {
        let _ = fs::rename(&tmp_path, &final_path);
    }
}

fn remove_receipt(dir: Option<&Path>, shell_id: &str) {
    let Some(dir) = dir else {
        return;
    };
    if is_safe_shell_id(shell_id) {
        let _ = fs::remove_file(dir.join(format!("{shell_id}.json")));
    }
}

fn prune_entries(map: &mut HashMap<String, ShellEntry>, receipts_dir: Option<&Path>) {
    let cutoff = Utc::now().timestamp_millis() - RETENTION_MS;
    let mut prunable: Vec<(String, i64)> = map
        .values()
        .filter(|e| e.state.is_terminal() && (e.notified || !e.background || e.manually_stopped))
        .map(|e| {
            (
                e.shell_id.clone(),
                e.finished_at_ms.unwrap_or(e.started_at_ms),
            )
        })
        .collect();
    prunable.sort_by_key(|(_, ts)| *ts);

    let mut excess = prunable.len().saturating_sub(MAX_COMPLETED_JOBS);
    for (sid, finished_at) in prunable {
        if finished_at < cutoff || excess > 0 {
            map.remove(&sid);
            remove_receipt(receipts_dir, &sid);
            excess = excess.saturating_sub(1);
        }
    }
}

/// RAII guard tracking an active `await_shell` waiter so a background shell finishing while
/// `await_shell` is actively waiting will not emit a duplicate revival; if `await_shell` is
/// dropped/cancelled before consuming a terminal result, the guard releases the revival.
struct AwaiterGuard {
    entries: Arc<Mutex<HashMap<String, ShellEntry>>>,
    revival_tx: broadcast::Sender<QuietRevivalEvent>,
    shell_id: String,
}

impl Drop for AwaiterGuard {
    fn drop(&mut self) {
        let maybe_revival = {
            let mut map = self.entries.lock().expect("pty entries mutex poisoned");
            if let Some(entry) = map.get_mut(&self.shell_id) {
                entry.active_awaiters = entry.active_awaiters.saturating_sub(1);
                if entry.is_eligible_for_revival() {
                    Some(entry.to_revival_event())
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(ev) = maybe_revival {
            let _ = self.revival_tx.send(ev);
        }
    }
}

/// Manages long-running PTY shells across all bots in the sandbox.
pub struct PtyShellManager {
    entries: Arc<Mutex<HashMap<String, ShellEntry>>>,
    revival_tx: broadcast::Sender<QuietRevivalEvent>,
    receipts_dir: Option<PathBuf>,
    boot_id: String,
}

impl Default for PtyShellManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PtyShellManager {
    /// Ephemeral in-memory manager (used by tests that do not need on-disk receipts).
    pub fn new() -> Self {
        let (revival_tx, _) = broadcast::channel(256);
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            revival_tx,
            receipts_dir: None,
            boot_id: Uuid::now_v7().to_string(),
        }
    }

    /// Durable manager persisted under `receipts_dir`.
    /// On restart:
    /// - Receipts still marked `running` from a previous boot are marked `stopped` +
    ///   `manually_stopped = true` + `notified = true` (never emitting spurious revivals).
    /// - Receipts already marked `notified = true` remain suppressed across restarts.
    pub fn open(receipts_dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&receipts_dir)
            .map_err(|e| format!("Failed creating shell receipts directory: {e}"))?;
        let boot_id = Uuid::now_v7().to_string();
        let (revival_tx, _) = broadcast::channel(256);
        let mut loaded = HashMap::new();
        let now_ms = Utc::now().timestamp_millis();

        if let Ok(rd) = fs::read_dir(&receipts_dir) {
            for dir_entry in rd.flatten() {
                let path = dir_entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                let Ok(mut receipt) = serde_json::from_slice::<ShellJobReceipt>(&bytes) else {
                    continue;
                };
                if !is_safe_shell_id(&receipt.shell_id) {
                    continue;
                }

                // Any shell left in `Running` from a previous computer boot died with the container
                // or process restart; mark it stopped & notified so it NEVER emits a ghost revival.
                let mut mutated = false;
                if receipt.state == ShellState::Running && receipt.boot_id != boot_id {
                    receipt.state = ShellState::Stopped;
                    receipt.manually_stopped = true;
                    receipt.notified = true;
                    receipt.finished_at_ms.get_or_insert(now_ms);
                    mutated = true;
                }

                let entry = ShellEntry {
                    shell_id: receipt.shell_id.clone(),
                    bot_id: receipt.bot_id,
                    run_id: receipt.run_id,
                    channel_id: receipt.channel_id,
                    command: receipt.command,
                    title: receipt.title,
                    boot_id: receipt.boot_id,
                    state: receipt.state,
                    exit_code: receipt.exit_code,
                    output: receipt.output,
                    started_at_ms: receipt.started_at_ms,
                    finished_at_ms: receipt.finished_at_ms,
                    background: receipt.background,
                    notified: receipt.notified,
                    manually_stopped: receipt.manually_stopped,
                    active_awaiters: 0,
                    kill_tx: None,
                    done_notify: Arc::new(Notify::new()),
                    output_notify: Arc::new(Notify::new()),
                };
                if mutated {
                    persist_receipt(Some(&receipts_dir), &entry);
                }
                loaded.insert(receipt.shell_id, entry);
            }
        }

        prune_entries(&mut loaded, Some(&receipts_dir));
        Ok(Self {
            entries: Arc::new(Mutex::new(loaded)),
            revival_tx,
            receipts_dir: Some(receipts_dir),
            boot_id,
        })
    }

    pub fn subscribe_revivals(&self) -> broadcast::Receiver<QuietRevivalEvent> {
        self.revival_tx.subscribe()
    }

    /// Backwards-compatible helper without `channel_id` / `title`.
    pub async fn run_command(
        &self,
        bot_id: String,
        run_id: Option<String>,
        command: String,
        cwd: Option<PathBuf>,
        inline_timeout: Duration,
    ) -> Result<ShellExecResult, String> {
        self.run_command_with_context(bot_id, run_id, None, command, None, cwd, inline_timeout)
            .await
    }

    /// Execute a command inside a real PTY. If it completes within `inline_timeout`, returns
    /// the completed output immediately and NEVER emits a quiet revival. Otherwise promotes it
    /// to a tracked background shell (`background = true`) and returns `status = "running"` + `shellId`.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_command_with_context(
        &self,
        bot_id: String,
        run_id: Option<String>,
        channel_id: Option<String>,
        command: String,
        title: Option<String>,
        cwd: Option<PathBuf>,
        inline_timeout: Duration,
    ) -> Result<ShellExecResult, String> {
        self.run_command_with_env(
            bot_id,
            run_id,
            channel_id,
            command,
            title,
            cwd,
            inline_timeout,
            std::collections::BTreeMap::new(),
        )
        .await
    }

    /// Execute a command inside a real PTY with ephemeral validated environment variables injected
    /// strictly into the spawned child process (NEVER stored in `ShellEntry`, receipts, or logs).
    #[allow(clippy::too_many_arguments)]
    pub async fn run_command_with_env(
        &self,
        bot_id: String,
        run_id: Option<String>,
        channel_id: Option<String>,
        command: String,
        title: Option<String>,
        cwd: Option<PathBuf>,
        inline_timeout: Duration,
        env: std::collections::BTreeMap<String, String>,
    ) -> Result<ShellExecResult, String> {
        let shell_id = format!("sh-{}", Uuid::now_v7());
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 24,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("Failed to allocate PTY: {e}"))?;

        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg(&command);
        if let Some(dir) = cwd {
            cmd.cwd(dir);
        }
        for (k, v) in env {
            if let Ok(valid_key) = botseat_core::chat::validate_process_secret_name(&k) {
                cmd.env(valid_key, v);
            }
        }

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("Failed to spawn PTY command: {e}"))?;
        let child_pid = child.process_id();
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("Failed to clone PTY reader: {e}"))?;
        let done_notify = Arc::new(Notify::new());
        let output_notify = Arc::new(Notify::new());
        let (kill_tx, kill_rx) = std::sync::mpsc::channel::<()>();
        let started_at_ms = Utc::now().timestamp_millis();
        let start_immediately_bg = inline_timeout.is_zero();

        {
            let mut map = self.entries.lock().expect("pty entries mutex poisoned");
            prune_entries(&mut map, self.receipts_dir.as_deref());
            let entry = ShellEntry {
                shell_id: shell_id.clone(),
                bot_id: bot_id.clone(),
                run_id: run_id.clone(),
                channel_id: channel_id.clone(),
                command: command.clone(),
                title: title.clone(),
                boot_id: self.boot_id.clone(),
                state: ShellState::Running,
                exit_code: None,
                output: String::new(),
                started_at_ms,
                finished_at_ms: None,
                background: false,
                notified: false,
                manually_stopped: false,
                active_awaiters: 0,
                kill_tx: Some(kill_tx),
                done_notify: Arc::clone(&done_notify),
                output_notify: Arc::clone(&output_notify),
            };
            map.insert(shell_id.clone(), entry);
        }

        // Spawn blocking reader thread to drain PTY output without blocking Tokio workers.
        let entries_reader = Arc::clone(&self.entries);
        let sid_reader = shell_id.clone();
        let out_notify_reader = Arc::clone(&output_notify);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let chunk = String::from_utf8_lossy(&buf[..n]);
                        let mut wrote = false;
                        {
                            let mut map =
                                entries_reader.lock().expect("pty entries mutex poisoned");
                            if let Some(entry) = map.get_mut(&sid_reader)
                                && entry.output.len() < MAX_SHELL_OUTPUT_BYTES
                            {
                                let remaining = MAX_SHELL_OUTPUT_BYTES - entry.output.len();
                                if chunk.len() <= remaining {
                                    entry.output.push_str(&chunk);
                                    wrote = true;
                                } else {
                                    let mut end = remaining;
                                    while end > 0 && !chunk.is_char_boundary(end) {
                                        end -= 1;
                                    }
                                    if end > 0 {
                                        entry.output.push_str(&chunk[..end]);
                                        wrote = true;
                                    }
                                }
                            }
                        }
                        if wrote {
                            out_notify_reader.notify_waiters();
                        }
                    }
                    Err(_) => break,
                }
            }
            // Keep pair.master alive until reader finishes.
            drop(pair.master);
        });

        // Spawn watcher thread to wait for child exit or kill signal and emit quiet revival.
        let entries_wait = Arc::clone(&self.entries);
        let revival_tx = self.revival_tx.clone();
        let sid_wait = shell_id.clone();
        let notify_wait = Arc::clone(&done_notify);
        let receipts_dir_wait = self.receipts_dir.clone();
        std::thread::spawn(move || {
            let mut manually_stopped = false;
            let exit_code = loop {
                if kill_rx.try_recv().is_ok() {
                    manually_stopped = true;
                    #[cfg(unix)]
                    if let Some(pid) = child_pid {
                        unsafe {
                            libc::kill(-(pid as libc::pid_t), libc::SIGTERM);
                            libc::kill(pid as libc::pid_t, libc::SIGTERM);
                        }
                    }
                    let _ = child.kill();
                    break child.wait().ok().map(|s| s.exit_code() as i32);
                }
                match child.try_wait() {
                    Ok(Some(status)) => break Some(status.exit_code() as i32),
                    Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                    Err(_) => break None,
                }
            };

            // Give reader thread a tiny grace window to flush final PTY bytes.
            std::thread::sleep(Duration::from_millis(25));

            let maybe_revival = {
                let mut map = entries_wait.lock().expect("pty entries mutex poisoned");
                if let Some(entry) = map.get_mut(&sid_wait) {
                    entry.kill_tx = None;
                    entry.exit_code = exit_code;
                    entry
                        .finished_at_ms
                        .get_or_insert_with(|| Utc::now().timestamp_millis());
                    if manually_stopped || entry.manually_stopped {
                        entry.manually_stopped = true;
                        entry.notified = true;
                        entry.state = ShellState::Stopped;
                    } else if exit_code == Some(0) {
                        entry.state = ShellState::Completed;
                    } else {
                        entry.state = ShellState::Failed;
                    }
                    if entry.background {
                        persist_receipt(receipts_dir_wait.as_deref(), entry);
                    }
                    if entry.is_eligible_for_revival() {
                        Some(entry.to_revival_event())
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            notify_wait.notify_waiters();
            if let Some(ev) = maybe_revival {
                let _ = revival_tx.send(ev);
            }
        });

        if start_immediately_bg {
            let mut map = self.entries.lock().expect("pty entries mutex poisoned");
            let entry = map
                .get_mut(&shell_id)
                .ok_or_else(|| "Shell vanished unexpectedly".to_owned())?;
            if entry.state.is_terminal() {
                // Fast command already finished before background promotion: return inline & suppress revival.
                entry.notified = true;
            } else {
                entry.background = true;
                persist_receipt(self.receipts_dir.as_deref(), entry);
            }
            return Ok(ShellExecResult {
                shell_id: entry.shell_id.clone(),
                status: entry.state.as_str().to_owned(),
                exit_code: entry.exit_code,
                output: entry.output.clone(),
                elapsed_ms: entry.elapsed_ms(),
            });
        }

        // Wait up to `inline_timeout` for quick completion (register waiter BEFORE locking to avoid lost wakeups).
        let wait_fut = async {
            loop {
                let notified = done_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                {
                    let mut map = self.entries.lock().expect("pty entries mutex poisoned");
                    if let Some(entry) = map.get_mut(&shell_id)
                        && entry.state.is_terminal()
                    {
                        entry.notified = true;
                        return ShellExecResult {
                            shell_id: entry.shell_id.clone(),
                            status: entry.state.as_str().to_owned(),
                            exit_code: entry.exit_code,
                            output: entry.output.clone(),
                            elapsed_ms: entry.elapsed_ms(),
                        };
                    }
                }
                notified.await;
            }
        };

        match tokio::time::timeout(inline_timeout, wait_fut).await {
            Ok(done) => Ok(done),
            Err(_) => {
                let mut map = self.entries.lock().expect("pty entries mutex poisoned");
                let entry = map
                    .get_mut(&shell_id)
                    .ok_or_else(|| "Shell vanished unexpectedly".to_owned())?;
                if entry.state.is_terminal() {
                    // Finished right at the timeout boundary: return inline and suppress revival.
                    entry.notified = true;
                    return Ok(ShellExecResult {
                        shell_id: entry.shell_id.clone(),
                        status: entry.state.as_str().to_owned(),
                        exit_code: entry.exit_code,
                        output: entry.output.clone(),
                        elapsed_ms: entry.elapsed_ms(),
                    });
                }
                // Promote to tracked background shell & persist receipt for restart safety.
                entry.background = true;
                persist_receipt(self.receipts_dir.as_deref(), entry);
                Ok(ShellExecResult {
                    shell_id: entry.shell_id.clone(),
                    status: entry.state.as_str().to_owned(),
                    exit_code: entry.exit_code,
                    output: entry.output.clone(),
                    elapsed_ms: entry.elapsed_ms(),
                })
            }
        }
    }

    /// Backwards-compatible `AwaitShell` helper (no bot filter or regex pattern).
    pub async fn await_shell(
        &self,
        shell_id: &str,
        timeout: Duration,
    ) -> Result<ShellExecResult, String> {
        let resp = self
            .await_shell_with_options(None, shell_id, timeout, None)
            .await
            .map_err(|e| e.to_string())?;
        Ok(ShellExecResult {
            shell_id: resp.shell_id,
            status: resp.status,
            exit_code: resp.exit_code,
            output: resp.output,
            elapsed_ms: resp.elapsed_ms,
        })
    }

    /// Full `AwaitShell` supporting bot ownership scoping, multiline regex `pattern`,
    /// non-blocking `timeout = 0` status checks, and race-free quiet-revival suppression
    /// ONLY once a terminal state is observed.
    pub async fn await_shell_with_options(
        &self,
        bot_id: Option<&str>,
        shell_id: &str,
        timeout: Duration,
        pattern: Option<&str>,
    ) -> Result<SandboxAwaitShellResponse, AwaitShellError> {
        let compiled_regex = match pattern {
            Some(pat) => Some(
                RegexBuilder::new(pat)
                    .multi_line(true)
                    .crlf(true)
                    .build()
                    .map_err(|e| {
                        AwaitShellError::InvalidPattern(format!(
                            "pattern is not valid RE2/regex syntax: {e}"
                        ))
                    })?,
            ),
            None => None,
        };

        let clamped_timeout = timeout.min(Duration::from_millis(MAX_AWAIT_SHELL_BLOCK_MS));
        let started_wait = Instant::now();
        let (done_notify, output_notify) = {
            let mut map = self.entries.lock().expect("pty entries mutex poisoned");
            let entry = map.get_mut(shell_id).ok_or_else(|| {
                AwaitShellError::NotFound(format!("Background shell '{shell_id}' not found"))
            })?;
            if let Some(expected_bot) = bot_id
                && entry.bot_id != expected_bot
            {
                return Err(AwaitShellError::NotFound(format!(
                    "Background shell '{shell_id}' not found"
                )));
            }
            entry.active_awaiters += 1;
            (
                Arc::clone(&entry.done_notify),
                Arc::clone(&entry.output_notify),
            )
        };

        let _guard = AwaiterGuard {
            entries: Arc::clone(&self.entries),
            revival_tx: self.revival_tx.clone(),
            shell_id: shell_id.to_owned(),
        };

        let deadline = started_wait + clamped_timeout;
        loop {
            let done_wait = done_notify.notified();
            tokio::pin!(done_wait);
            done_wait.as_mut().enable();
            let out_wait = output_notify.notified();
            tokio::pin!(out_wait);
            if compiled_regex.is_some() {
                out_wait.as_mut().enable();
            }

            {
                let mut map = self.entries.lock().expect("pty entries mutex poisoned");
                let entry = map.get_mut(shell_id).ok_or_else(|| {
                    AwaitShellError::NotFound(format!("Background shell '{shell_id}' not found"))
                })?;
                let (pattern_matched, regex_match) = match &compiled_regex {
                    Some(re) => match re.find(&entry.output) {
                        Some(m) => (Some(true), Some(truncate_regex_match(m.as_str()))),
                        None => (Some(false), None),
                    },
                    None => (None, None),
                };
                let is_terminal = entry.state.is_terminal();
                let hit_pattern = pattern_matched == Some(true);
                let timed_out = Instant::now() >= deadline;

                if is_terminal || hit_pattern || timed_out {
                    if is_terminal && !entry.notified {
                        entry.notified = true;
                        persist_receipt(self.receipts_dir.as_deref(), entry);
                    }
                    let error = if entry.state == ShellState::Stopped {
                        Some("Background shell was stopped before completion".to_owned())
                    } else {
                        None
                    };
                    return Ok(SandboxAwaitShellResponse {
                        shell_id: entry.shell_id.clone(),
                        status: entry.state.as_str().to_owned(),
                        exit_code: entry.exit_code,
                        output: entry.output.clone(),
                        elapsed_ms: entry.elapsed_ms(),
                        waited_ms: started_wait.elapsed().as_millis() as u64,
                        pattern_matched,
                        regex_match,
                        error,
                    });
                }
            }

            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                continue;
            }
            let wait_slice = rem.min(Duration::from_millis(100));
            tokio::select! {
                _ = &mut done_wait => {}
                _ = &mut out_wait, if compiled_regex.is_some() => {}
                _ = tokio::time::sleep(wait_slice) => {}
            }
        }
    }

    /// List all finished background shells whose quiet revival has not yet been acknowledged.
    pub fn pending_revivals(&self, bot_id_filter: Option<&str>) -> Vec<SandboxShellCompletion> {
        let map = self.entries.lock().expect("pty entries mutex poisoned");
        let mut out: Vec<SandboxShellCompletion> = map
            .values()
            .filter(|e| {
                e.is_eligible_for_revival() && bot_id_filter.is_none_or(|target| e.bot_id == target)
            })
            .map(|e| e.to_revival_event().to_completion())
            .collect();
        out.sort_by(|a, b| a.shell_id.cmp(&b.shell_id));
        out
    }

    /// Durably mark completed background shell(s) as notified (called after server push or worker pull ack).
    pub fn mark_notified(&self, shell_ids: &[String]) -> usize {
        let mut map = self.entries.lock().expect("pty entries mutex poisoned");
        let mut acked = 0usize;
        for sid in shell_ids {
            if let Some(entry) = map.get_mut(sid)
                && !entry.notified
            {
                entry.notified = true;
                persist_receipt(self.receipts_dir.as_deref(), entry);
                acked += 1;
            }
        }
        prune_entries(&mut map, self.receipts_dir.as_deref());
        acked
    }

    /// Stop all running background shells for `bot_id` (or all bots if `bot_id` is `None`).
    /// Also suppresses any unnotified pending revivals for the stopped bot(s).
    pub fn stop_for_bot(&self, bot_id: Option<&str>) -> usize {
        let mut map = self.entries.lock().expect("pty entries mutex poisoned");
        let mut stopped = 0usize;
        let now_ms = Utc::now().timestamp_millis();
        for entry in map.values_mut() {
            if let Some(target_bot) = bot_id
                && entry.bot_id != target_bot
            {
                continue;
            }
            if entry.state == ShellState::Running {
                entry.manually_stopped = true;
                entry.notified = true;
                entry.state = ShellState::Stopped;
                entry.finished_at_ms.get_or_insert(now_ms);
                if let Some(tx) = entry.kill_tx.take() {
                    let _ = tx.send(());
                }
                persist_receipt(self.receipts_dir.as_deref(), entry);
                entry.done_notify.notify_waiters();
                stopped += 1;
            } else if !entry.notified {
                // Suppress any unconsumed completion queued right before stop_bot landed.
                entry.notified = true;
                persist_receipt(self.receipts_dir.as_deref(), entry);
            }
        }
        stopped
    }

    /// Stop all running background shells matching `bot_id` AND any of `run_ids`.
    /// Also suppresses any unnotified pending revivals belonging to those `run_ids`.
    pub fn stop_for_runs(&self, bot_id: &str, run_ids: &[String]) -> usize {
        let mut map = self.entries.lock().expect("pty entries mutex poisoned");
        let mut stopped = 0usize;
        let now_ms = Utc::now().timestamp_millis();
        for entry in map.values_mut() {
            if entry.bot_id != bot_id {
                continue;
            }
            let matches_run = entry
                .run_id
                .as_deref()
                .is_some_and(|rid| run_ids.iter().any(|r| r == rid));
            if !matches_run {
                continue;
            }
            if entry.state == ShellState::Running {
                entry.manually_stopped = true;
                entry.notified = true;
                entry.state = ShellState::Stopped;
                entry.finished_at_ms.get_or_insert(now_ms);
                if let Some(tx) = entry.kill_tx.take() {
                    let _ = tx.send(());
                }
                persist_receipt(self.receipts_dir.as_deref(), entry);
                entry.done_notify.notify_waiters();
                stopped += 1;
            } else if !entry.notified {
                entry.notified = true;
                persist_receipt(self.receipts_dir.as_deref(), entry);
            }
        }
        stopped
    }

    /// Snapshot currently active shell IDs (logged during graceful shutdown).
    pub fn active_shell_ids(&self) -> Vec<String> {
        self.entries
            .lock()
            .expect("pty entries mutex poisoned")
            .values()
            .filter(|e| e.state == ShellState::Running)
            .map(|e| e.shell_id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn fast_inline_command_never_emits_quiet_revival() {
        let mgr = PtyShellManager::new();
        let mut rx = mgr.subscribe_revivals();
        let res = mgr
            .run_command(
                "bot-1".into(),
                Some("run-1".into()),
                "echo fast_inline".into(),
                None,
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert_eq!(res.status, "completed");
        assert!(res.output.contains("fast_inline"));
        assert!(
            tokio::time::timeout(Duration::from_millis(120), rx.recv())
                .await
                .is_err(),
            "Inline-completed shell must NEVER emit a quiet revival"
        );
        assert!(mgr.pending_revivals(None).is_empty());
    }

    #[tokio::test]
    async fn await_shell_partial_timeout_still_allows_revival_after_completion() {
        let mgr = PtyShellManager::new();
        let mut rx = mgr.subscribe_revivals();
        let bg = mgr
            .run_command(
                "bot-1".into(),
                Some("run-1".into()),
                "sleep 0.35 && echo later_done".into(),
                None,
                Duration::from_millis(40),
            )
            .await
            .unwrap();
        assert_eq!(bg.status, "running");

        // Non-blocking status check while still running must NOT suppress subsequent revival
        let peek = mgr
            .await_shell_with_options(Some("bot-1"), &bg.shell_id, Duration::ZERO, None)
            .await
            .unwrap();
        assert_eq!(peek.status, "running");

        let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("Quiet revival must still fire after non-terminal AwaitShell peek")
            .unwrap();
        assert_eq!(ev.shell_id, bg.shell_id);
        assert!(ev.output_tail.contains("later_done"));
    }

    #[tokio::test]
    async fn await_shell_pattern_matching_and_bot_ownership_isolation() {
        let mgr = PtyShellManager::new();
        let bg = mgr
            .run_command(
                "bot-owner".into(),
                Some("run-pat".into()),
                "echo READY_LINE_42 && sleep 0.5 && echo FINISHED".into(),
                None,
                Duration::from_millis(30),
            )
            .await
            .unwrap();
        assert_eq!(bg.status, "running");

        // Wrong bot cannot inspect another bot's shell
        let err = mgr
            .await_shell_with_options(Some("bot-other"), &bg.shell_id, Duration::ZERO, None)
            .await
            .unwrap_err();
        assert!(matches!(err, AwaitShellError::NotFound(_)));

        // Invalid regex returns InvalidPattern
        let bad = mgr
            .await_shell_with_options(
                Some("bot-owner"),
                &bg.shell_id,
                Duration::ZERO,
                Some("[unclosed"),
            )
            .await
            .unwrap_err();
        assert!(matches!(bad, AwaitShellError::InvalidPattern(_)));

        // Multiline regex matches while still running
        let matched = mgr
            .await_shell_with_options(
                Some("bot-owner"),
                &bg.shell_id,
                Duration::from_secs(3),
                Some("^READY_LINE_\\d+$"),
            )
            .await
            .unwrap();
        assert_eq!(matched.pattern_matched, Some(true));
        assert_eq!(matched.regex_match.as_deref(), Some("READY_LINE_42"));
    }

    #[tokio::test]
    async fn restart_persists_notified_and_marks_orphaned_running_stopped_without_revival() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("shell-jobs");

        let (done_id, running_id) = {
            let mgr = PtyShellManager::open(dir.clone()).unwrap();
            let mut rx = mgr.subscribe_revivals();
            let done = mgr
                .run_command(
                    "bot-1".into(),
                    Some("run-a".into()),
                    "sleep 0.12 && echo finished_before_restart".into(),
                    None,
                    Duration::from_millis(30),
                )
                .await
                .unwrap();
            let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(ev.shell_id, done.shell_id);
            assert_eq!(mgr.mark_notified(std::slice::from_ref(&done.shell_id)), 1);

            let still_running = mgr
                .run_command(
                    "bot-1".into(),
                    Some("run-b".into()),
                    "sleep 30".into(),
                    None,
                    Duration::from_millis(30),
                )
                .await
                .unwrap();
            assert_eq!(still_running.status, "running");
            // Simulate abrupt restart without calling stop_for_bot
            (done.shell_id, still_running.shell_id)
        };

        // Reopen manager after simulated computer restart
        let reopened = PtyShellManager::open(dir).unwrap();
        assert!(
            reopened.pending_revivals(None).is_empty(),
            "Restart must emit zero duplicate revivals for notified or orphaned shells"
        );
        let done_check = reopened
            .await_shell_with_options(Some("bot-1"), &done_id, Duration::ZERO, None)
            .await
            .unwrap();
        assert_eq!(done_check.status, "completed");

        let orphan_check = reopened
            .await_shell_with_options(Some("bot-1"), &running_id, Duration::ZERO, None)
            .await
            .unwrap();
        assert_eq!(orphan_check.status, "stopped");
    }

    #[tokio::test]
    async fn run_command_with_env_injects_validated_secrets_without_persisting_to_receipt() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("shell-jobs");
        let mgr = PtyShellManager::open(dir.clone()).unwrap();

        let mut env = std::collections::BTreeMap::new();
        env.insert(
            "UNRAID_ROOT_PASSWORD".to_owned(),
            "TopSecretPass9988!".to_owned(),
        );
        // Reserved system env var must be silently ignored
        env.insert("LD_PRELOAD".to_owned(), "/tmp/evil.so".to_owned());

        let res = mgr
            .run_command_with_env(
                "bot-1".into(),
                Some("run-sec".into()),
                None,
                r#"if [ "$UNRAID_ROOT_PASSWORD" = "TopSecretPass9988!" ] && [ -z "$LD_PRELOAD" ]; then echo ENV_OK; else echo ENV_BAD; fi"#.into(),
                Some("check-secret-env".into()),
                None,
                Duration::from_secs(5),
                env,
            )
            .await
            .unwrap();
        assert_eq!(res.status, "completed");
        assert_eq!(res.exit_code, Some(0));
        assert!(res.output.contains("ENV_OK"), "got: {}", res.output);

        // Verify zero secret plaintext persisted in any receipt file on disk
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let content = std::fs::read_to_string(entry.path()).unwrap_or_default();
            assert!(
                !content.contains("TopSecretPass9988!"),
                "Receipt file leaked secret plaintext!"
            );
        }
    }
}
