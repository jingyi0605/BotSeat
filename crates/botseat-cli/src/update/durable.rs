//! Durable update state (`update-state.json`), append-only event stream (`update-events.jsonl`),
//! real-time flushed `@@BOTSEAT_UPDATE@@` wire protocol, and continuous follower tailing until
//! terminal state or dead worker detection.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::atomic::{append_line_0600, write_atomic_0600};
use crate::config::paths::InstallationPaths;
use crate::errors::{CliError, CliResult};
use crate::guards::lock::is_pid_alive;
use crate::redaction::SensitiveRedactor;

pub const UPDATE_PROGRESS_PREFIX: &str = "@@BOTSEAT_UPDATE@@";

/// Canonical persisted update phases (Spec 003 design.md §3.2.2 / §4.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdatePhase {
    Checking,
    UpdatingCli,
    Downloading,
    Pulling,
    BackingUp,
    Restarting,
    Verifying,
    RollingBack,
    Complete,
    Error,
}

impl UpdatePhase {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::UpdatingCli => "updating-cli",
            Self::Downloading => "downloading",
            Self::Pulling => "pulling",
            Self::BackingUp => "backing-up",
            Self::Restarting => "restarting",
            Self::Verifying => "verifying",
            Self::RollingBack => "rolling-back",
            Self::Complete => "complete",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateJobStatus {
    Running,
    Complete,
    Error,
}

/// Persisted state saved atomically to `update-state.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedUpdateState {
    pub schema_version: u32,
    pub job_id: String,
    pub sequence: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worker_pid: Option<u32>,
    pub status: UpdateJobStatus,
    pub phase: UpdatePhase,
    pub from_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
    pub started_at: String,
    pub updated_at: String,
}

/// Single event line emitted to `update-events.jsonl` and `@@BOTSEAT_UPDATE@@` stdout.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgressEvent {
    pub phase: UpdatePhase,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub job_id: String,
    pub sequence: u64,
    pub safe_to_close_desktop: bool,
    pub ts: String,
}

impl PersistedUpdateState {
    pub fn new(from_version: impl Into<String>, target_version: Option<String>) -> Self {
        Self::new_with_job_id(Uuid::new_v4().to_string(), from_version, target_version)
    }

    pub fn new_with_job_id(
        job_id: impl Into<String>,
        from_version: impl Into<String>,
        target_version: Option<String>,
    ) -> Self {
        let now = Utc::now().to_rfc3339();
        Self {
            schema_version: 1,
            job_id: job_id.into(),
            sequence: 0,
            worker_pid: Some(std::process::id()),
            status: UpdateJobStatus::Running,
            phase: UpdatePhase::Checking,
            from_version: from_version.into(),
            target_version,
            message: "Checking update eligibility".to_owned(),
            backup_path: None,
            started_at: now.clone(),
            updated_at: now,
        }
    }

    pub fn read_optional(path: &Path) -> CliResult<Option<Self>> {
        if !path.is_file() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw).ok())
    }

    pub fn is_active(&self) -> bool {
        self.status == UpdateJobStatus::Running && self.worker_pid.is_some_and(is_pid_alive)
    }

    pub fn to_progress_event(&self) -> UpdateProgressEvent {
        UpdateProgressEvent {
            phase: self.phase,
            message: self.message.clone(),
            version: self.target_version.clone(),
            job_id: self.job_id.clone(),
            sequence: self.sequence,
            safe_to_close_desktop: true,
            ts: self.updated_at.clone(),
        }
    }
}

/// Format a progress event as `@@BOTSEAT_UPDATE@@{...}` single-line wire message.
pub fn format_update_progress_line(event: &UpdateProgressEvent) -> String {
    let json = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_owned());
    format!("{UPDATE_PROGRESS_PREFIX}{json}")
}

/// Emit a single line immediately to stdout and flush (P1-2 real-time streaming).
pub fn emit_stdout_line_flushed(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// Stateful recorder that atomically updates `update-state.json`, appends to `update-events.jsonl`,
/// and optionally streams `@@BOTSEAT_UPDATE@@` lines immediately to stdout when running inline.
pub struct UpdateJournal {
    paths: InstallationPaths,
    state: PersistedUpdateState,
    redactor: SensitiveRedactor,
    json_progress: bool,
    stream_stdout: bool,
    emitted_lines: Vec<String>,
}

impl UpdateJournal {
    /// Resume an existing running journal with the same `job_id` (used after CLI self-upgrade
    /// handoff so `update-events.jsonl` and sequence numbering stay continuous), or start fresh.
    pub fn resume_or_start(
        paths: InstallationPaths,
        job_id: Option<String>,
        from_version: impl Into<String>,
        target_version: Option<String>,
        redactor: SensitiveRedactor,
        json_progress: bool,
        stream_stdout: bool,
    ) -> CliResult<Self> {
        let from_version = from_version.into();
        if let Some(ref id) = job_id
            && let Some(mut existing) =
                PersistedUpdateState::read_optional(&paths.update_state_file())?
            && existing.job_id == *id
            && existing.status == UpdateJobStatus::Running
        {
            existing.worker_pid = Some(std::process::id());
            if let Some(tgt) = target_version {
                existing.target_version = Some(tgt);
            }
            existing.updated_at = Utc::now().to_rfc3339();
            write_atomic_0600(
                &paths.update_state_file(),
                &serde_json::to_vec_pretty(&existing)?,
            )?;
            return Ok(Self {
                paths,
                state: existing,
                redactor,
                json_progress,
                stream_stdout,
                emitted_lines: Vec::new(),
            });
        }
        Self::start_new(
            paths,
            job_id,
            from_version,
            target_version,
            redactor,
            json_progress,
            stream_stdout,
        )
    }

    /// Atomically hand off ownership of `update-state.json` to a newly spawned CLI worker PID
    /// before the old worker exits so foreground followers never observe a false dead-worker error.
    pub fn handoff_to_pid(&mut self, child_pid: u32) -> CliResult<()> {
        self.state.worker_pid = Some(child_pid);
        self.state.updated_at = Utc::now().to_rfc3339();
        write_atomic_0600(
            &self.paths.update_state_file(),
            &serde_json::to_vec_pretty(&self.state)?,
        )
    }

    pub fn start_new(
        paths: InstallationPaths,
        job_id: Option<String>,
        from_version: impl Into<String>,
        target_version: Option<String>,
        redactor: SensitiveRedactor,
        json_progress: bool,
        stream_stdout: bool,
    ) -> CliResult<Self> {
        let _ = std::fs::remove_file(paths.update_events_file());
        let state = match job_id {
            Some(id) => PersistedUpdateState::new_with_job_id(id, from_version, target_version),
            None => PersistedUpdateState::new(from_version, target_version),
        };
        let mut journal = Self {
            paths,
            state,
            redactor,
            json_progress,
            stream_stdout,
            emitted_lines: Vec::new(),
        };
        journal.persist_and_record()?;
        Ok(journal)
    }

    pub fn state(&self) -> &PersistedUpdateState {
        &self.state
    }

    pub fn set_backup_path(&mut self, path: impl Into<String>) {
        self.state.backup_path = Some(path.into());
    }

    pub fn transition(
        &mut self,
        phase: UpdatePhase,
        status: UpdateJobStatus,
        message: impl AsRef<str>,
    ) -> CliResult<()> {
        self.state.sequence = self.state.sequence.saturating_add(1);
        self.state.phase = phase;
        self.state.status = status;
        self.state.message = self.redactor.redact(message.as_ref());
        self.state.updated_at = Utc::now().to_rfc3339();
        self.persist_and_record()
    }

    pub fn emitted_lines(&self) -> &[String] {
        &self.emitted_lines
    }

    fn persist_and_record(&mut self) -> CliResult<()> {
        let ev = self.state.to_progress_event();
        let raw_json = serde_json::to_string(&ev)?;
        append_line_0600(&self.paths.update_events_file(), &raw_json)?;
        write_atomic_0600(
            &self.paths.update_state_file(),
            &serde_json::to_vec_pretty(&self.state)?,
        )?;
        if self.json_progress {
            let line = format_update_progress_line(&ev);
            if self.stream_stdout {
                emit_stdout_line_flushed(&line);
            }
            self.emitted_lines.push(line);
        }
        Ok(())
    }
}

/// Replay persisted events from `update-events.jsonl` for a specific `job_id` strictly after `after_sequence`.
pub fn replay_update_events(
    paths: &InstallationPaths,
    job_id: &str,
    after_sequence: Option<u64>,
) -> CliResult<Vec<UpdateProgressEvent>> {
    let file = paths.update_events_file();
    if !file.is_file() {
        return Ok(Vec::new());
    }
    let content = std::fs::read_to_string(file)?;
    let mut events = Vec::new();
    for line in content.lines() {
        if let Ok(ev) = serde_json::from_str::<UpdateProgressEvent>(line.trim())
            && ev.job_id == job_id
            && after_sequence.is_none_or(|seq| ev.sequence > seq)
        {
            events.push(ev);
        }
    }
    Ok(events)
}

/// Continuously tail `update-events.jsonl` and `update-state.json` for `job_id`, streaming each
/// event line to stdout with immediate flush until the background worker reaches `Complete` or
/// `Error`, or dies unexpectedly (marking stale error).
pub async fn follow_update_job(
    paths: &InstallationPaths,
    job_id: &str,
    expected_worker_pid: Option<u32>,
    json_progress: bool,
    stream_to_stdout: bool,
) -> CliResult<(PersistedUpdateState, Vec<String>)> {
    let mut last_seq: Option<u64> = None;
    let mut collected = Vec::new();
    let start_wait = tokio::time::Instant::now();

    loop {
        let new_events = replay_update_events(paths, job_id, last_seq)?;
        for ev in new_events {
            last_seq = Some(ev.sequence);
            let line = if json_progress {
                format_update_progress_line(&ev)
            } else {
                format!("[{}] {}", ev.phase.as_str(), ev.message)
            };
            if stream_to_stdout {
                emit_stdout_line_flushed(&line);
            }
            collected.push(line);
        }

        if let Some(mut state) = PersistedUpdateState::read_optional(&paths.update_state_file())?
            && state.job_id == job_id
        {
            match state.status {
                UpdateJobStatus::Complete => {
                    let tail = replay_update_events(paths, job_id, last_seq)?;
                    for ev in tail {
                        let line = if json_progress {
                            format_update_progress_line(&ev)
                        } else {
                            format!("[{}] {}", ev.phase.as_str(), ev.message)
                        };
                        if stream_to_stdout {
                            emit_stdout_line_flushed(&line);
                        }
                        collected.push(line);
                    }
                    return Ok((state, collected));
                }
                UpdateJobStatus::Error => {
                    let tail = replay_update_events(paths, job_id, last_seq)?;
                    for ev in tail {
                        let line = if json_progress {
                            format_update_progress_line(&ev)
                        } else {
                            format!("[{}] {}", ev.phase.as_str(), ev.message)
                        };
                        if stream_to_stdout {
                            emit_stdout_line_flushed(&line);
                        }
                        collected.push(line);
                    }
                    return Err(CliError::unknown(state.message));
                }
                UpdateJobStatus::Running => {
                    let pid = state.worker_pid.or(expected_worker_pid);
                    // Wait a brief startup grace if PID is not yet recorded, then verify liveness.
                    if let Some(p) = pid
                        && !is_pid_alive(p)
                    {
                        // Drain one final time in case worker exited right after writing final event.
                        let tail = replay_update_events(paths, job_id, last_seq)?;
                        for ev in tail {
                            let line = if json_progress {
                                format_update_progress_line(&ev)
                            } else {
                                format!("[{}] {}", ev.phase.as_str(), ev.message)
                            };
                            if stream_to_stdout {
                                emit_stdout_line_flushed(&line);
                            }
                            collected.push(line);
                        }
                        if let Some(final_state) =
                            PersistedUpdateState::read_optional(&paths.update_state_file())?
                            && final_state.job_id == job_id
                        {
                            if final_state.status == UpdateJobStatus::Complete {
                                return Ok((final_state, collected));
                            }
                            if final_state.status == UpdateJobStatus::Error {
                                return Err(CliError::unknown(final_state.message));
                            }
                            // CLI self-upgrade handoff transferred ownership to a new worker PID.
                            if final_state.status == UpdateJobStatus::Running
                                && final_state.worker_pid != Some(p)
                                && final_state.is_active()
                            {
                                tokio::time::sleep(Duration::from_millis(80)).await;
                                continue;
                            }
                        }

                        // Worker died without reaching terminal state: mark stale & exit error.
                        state.status = UpdateJobStatus::Error;
                        state.phase = UpdatePhase::Error;
                        state.sequence = state.sequence.saturating_add(1);
                        state.message = format!(
                            "Background update worker (PID {p}) exited unexpectedly before completion. See {} for diagnostics.",
                            paths.update_log_file().display()
                        );
                        state.updated_at = Utc::now().to_rfc3339();
                        let _ = write_atomic_0600(
                            &paths.update_state_file(),
                            &serde_json::to_vec_pretty(&state)?,
                        );
                        let err_ev = state.to_progress_event();
                        let _ = append_line_0600(
                            &paths.update_events_file(),
                            &serde_json::to_string(&err_ev)?,
                        );
                        let line = if json_progress {
                            format_update_progress_line(&err_ev)
                        } else {
                            format!("[error] {}", state.message)
                        };
                        if stream_to_stdout {
                            emit_stdout_line_flushed(&line);
                        }
                        return Err(CliError::unknown(state.message));
                    }
                }
            }
        } else if let Some(p) = expected_worker_pid
            && !is_pid_alive(p)
            && start_wait.elapsed() > Duration::from_secs(2)
        {
            return Err(CliError::unknown(format!(
                "Detached update worker (PID {p}) exited before writing update-state.json. Check {}.",
                paths.update_log_file().display()
            )));
        }

        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}
