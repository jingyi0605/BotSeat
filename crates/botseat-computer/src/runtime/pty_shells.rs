//! Real PTY background shell manager with timeout promotion, `AwaitShell` deduplication,
//! quiet revival notifications, and per-bot / per-run process-group teardown (`FP-049`).

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast};
use uuid::Uuid;

/// Maximum captured output per shell session (2 MiB) to bound memory.
const MAX_SHELL_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellExecResult {
    pub shell_id: String,
    pub status: String,
    pub exit_code: Option<i32>,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuietRevivalEvent {
    pub bot_id: String,
    pub run_id: Option<String>,
    pub shell_id: String,
    pub status: String,
    pub exit_code: Option<i32>,
    pub output_tail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
}

struct ShellEntry {
    shell_id: String,
    bot_id: String,
    run_id: Option<String>,
    state: ShellState,
    exit_code: Option<i32>,
    output: String,
    awaited_in_turn: bool,
    kill_tx: Option<std::sync::mpsc::Sender<()>>,
    done_notify: Arc<Notify>,
}

/// Manages long-running PTY shells across all bots in the sandbox.
pub struct PtyShellManager {
    entries: Arc<Mutex<HashMap<String, ShellEntry>>>,
    revival_tx: broadcast::Sender<QuietRevivalEvent>,
}

impl Default for PtyShellManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PtyShellManager {
    pub fn new() -> Self {
        let (revival_tx, _) = broadcast::channel(256);
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
            revival_tx,
        }
    }

    pub fn subscribe_revivals(&self) -> broadcast::Receiver<QuietRevivalEvent> {
        self.revival_tx.subscribe()
    }

    /// Execute a command inside a real PTY. If it completes within `inline_timeout`, returns
    /// the completed output immediately and suppresses quiet revival. Otherwise promotes it
    /// to a tracked background shell and returns `status = "running"` + `shellId`.
    pub async fn run_command(
        &self,
        bot_id: String,
        run_id: Option<String>,
        command: String,
        cwd: Option<PathBuf>,
        inline_timeout: Duration,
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
        let (kill_tx, kill_rx) = std::sync::mpsc::channel::<()>();

        {
            let mut map = self.entries.lock().expect("pty entries mutex poisoned");
            map.insert(
                shell_id.clone(),
                ShellEntry {
                    shell_id: shell_id.clone(),
                    bot_id: bot_id.clone(),
                    run_id: run_id.clone(),
                    state: ShellState::Running,
                    exit_code: None,
                    output: String::new(),
                    awaited_in_turn: false,
                    kill_tx: Some(kill_tx),
                    done_notify: Arc::clone(&done_notify),
                },
            );
        }

        // Spawn blocking reader thread to drain PTY output without blocking Tokio workers.
        let entries_reader = Arc::clone(&self.entries);
        let sid_reader = shell_id.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let chunk = String::from_utf8_lossy(&buf[..n]);
                        let mut map = entries_reader.lock().expect("pty entries mutex poisoned");
                        if let Some(entry) = map.get_mut(&sid_reader)
                            && entry.output.len() < MAX_SHELL_OUTPUT_BYTES
                        {
                            let remaining = MAX_SHELL_OUTPUT_BYTES - entry.output.len();
                            if chunk.len() <= remaining {
                                entry.output.push_str(&chunk);
                            } else {
                                let mut end = remaining;
                                while end > 0 && !chunk.is_char_boundary(end) {
                                    end -= 1;
                                }
                                entry.output.push_str(&chunk[..end]);
                            }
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
                    entry.state = if manually_stopped {
                        ShellState::Stopped
                    } else if exit_code == Some(0) {
                        ShellState::Completed
                    } else {
                        ShellState::Failed
                    };
                    if !manually_stopped && !entry.awaited_in_turn {
                        let tail_start = entry.output.len().saturating_sub(2048);
                        let mut valid_start = tail_start;
                        while valid_start < entry.output.len()
                            && !entry.output.is_char_boundary(valid_start)
                        {
                            valid_start += 1;
                        }
                        Some(QuietRevivalEvent {
                            bot_id: entry.bot_id.clone(),
                            run_id: entry.run_id.clone(),
                            shell_id: entry.shell_id.clone(),
                            status: entry.state.as_str().to_owned(),
                            exit_code,
                            output_tail: entry.output[valid_start..].to_owned(),
                        })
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

        // Wait up to `inline_timeout` for quick completion.
        let wait_fut = async {
            loop {
                {
                    let mut map = self.entries.lock().expect("pty entries mutex poisoned");
                    if let Some(entry) = map.get_mut(&shell_id)
                        && entry.state != ShellState::Running
                    {
                        entry.awaited_in_turn = true;
                        return ShellExecResult {
                            shell_id: entry.shell_id.clone(),
                            status: entry.state.as_str().to_owned(),
                            exit_code: entry.exit_code,
                            output: entry.output.clone(),
                        };
                    }
                }
                done_notify.notified().await;
            }
        };

        match tokio::time::timeout(inline_timeout, wait_fut).await {
            Ok(done) => Ok(done),
            Err(_) => {
                let map = self.entries.lock().expect("pty entries mutex poisoned");
                let entry = map
                    .get(&shell_id)
                    .ok_or_else(|| "Shell vanished unexpectedly".to_owned())?;
                Ok(ShellExecResult {
                    shell_id: entry.shell_id.clone(),
                    status: entry.state.as_str().to_owned(),
                    exit_code: entry.exit_code,
                    output: entry.output.clone(),
                })
            }
        }
    }

    /// `AwaitShell`: waits for a background shell to finish and suppresses subsequent quiet revival.
    pub async fn await_shell(
        &self,
        shell_id: &str,
        timeout: Duration,
    ) -> Result<ShellExecResult, String> {
        let notify = {
            let mut map = self.entries.lock().expect("pty entries mutex poisoned");
            let entry = map
                .get_mut(shell_id)
                .ok_or_else(|| format!("Background shell '{shell_id}' not found"))?;
            // Mark awaited so finishing during this call will NOT emit a duplicate quiet revival.
            entry.awaited_in_turn = true;
            if entry.state != ShellState::Running {
                return Ok(ShellExecResult {
                    shell_id: entry.shell_id.clone(),
                    status: entry.state.as_str().to_owned(),
                    exit_code: entry.exit_code,
                    output: entry.output.clone(),
                });
            }
            Arc::clone(&entry.done_notify)
        };

        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            let _ =
                tokio::time::timeout(rem.min(Duration::from_millis(100)), notify.notified()).await;
            let map = self.entries.lock().expect("pty entries mutex poisoned");
            if let Some(entry) = map.get(shell_id)
                && entry.state != ShellState::Running
            {
                return Ok(ShellExecResult {
                    shell_id: entry.shell_id.clone(),
                    status: entry.state.as_str().to_owned(),
                    exit_code: entry.exit_code,
                    output: entry.output.clone(),
                });
            }
        }

        let map = self.entries.lock().expect("pty entries mutex poisoned");
        let entry = map
            .get(shell_id)
            .ok_or_else(|| format!("Background shell '{shell_id}' not found"))?;
        Ok(ShellExecResult {
            shell_id: entry.shell_id.clone(),
            status: entry.state.as_str().to_owned(),
            exit_code: entry.exit_code,
            output: entry.output.clone(),
        })
    }

    /// Stop all running background shells for `bot_id` (or all bots if `bot_id` is `None`).
    pub fn stop_for_bot(&self, bot_id: Option<&str>) -> usize {
        let mut map = self.entries.lock().expect("pty entries mutex poisoned");
        let mut stopped = 0usize;
        for entry in map.values_mut() {
            if entry.state != ShellState::Running {
                continue;
            }
            if let Some(target_bot) = bot_id
                && entry.bot_id != target_bot
            {
                continue;
            }
            if let Some(tx) = entry.kill_tx.take() {
                let _ = tx.send(());
                entry.state = ShellState::Stopped;
                stopped += 1;
            }
        }
        stopped
    }

    /// Stop all running background shells matching `bot_id` AND any of `run_ids`.
    pub fn stop_for_runs(&self, bot_id: &str, run_ids: &[String]) -> usize {
        let mut map = self.entries.lock().expect("pty entries mutex poisoned");
        let mut stopped = 0usize;
        for entry in map.values_mut() {
            if entry.state != ShellState::Running || entry.bot_id != bot_id {
                continue;
            }
            let matches_run = entry
                .run_id
                .as_deref()
                .is_some_and(|rid| run_ids.iter().any(|r| r == rid));
            if !matches_run {
                continue;
            }
            if let Some(tx) = entry.kill_tx.take() {
                let _ = tx.send(());
                entry.state = ShellState::Stopped;
                stopped += 1;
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
