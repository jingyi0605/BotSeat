//! Native Rust macOS Messages (`FP-093`) and Contacts (`FP-094`) host bridge engine.
//!
//! - Pure Rust data-only `attributedBody` decoding (`typedstream` v4, `bplist00`, byte-scan fallback)
//! - Strictly read-only `chat.db` queries with dynamic cross-macOS-version schema detection
//! - Prompt-free macOS permissions probing (`fullDiskAccess`, `automation`, `contacts`)
//! - Contacts lookup capped at 200 results with E.164 normalization & silent `people` enrichment
//! - Safe AppleScript `argv` sending with durable `NativeActionReceipts` idempotency
//! - Explicit `messages_platform_unsupported` errors on non-macOS hosts

pub mod access;
pub mod body;
pub mod chat_db;
pub mod contacts;
pub mod handler;

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub use access::MessagesAccess;
pub use body::{
    APPLE_EPOCH_MS, MessageBody, MessageRun, iso_ms, message_body, message_date, message_ms,
    message_ms_sql, wire_attachment,
};
pub use chat_db::MacMessages;
pub use contacts::{ContactRecord, FindContactsResult, MacContacts, normalize_contact};
pub use handler::{MacMessagesCapabilityHandler, MessagesBridgeConfig};

/// Default command timeout for native helper invocations (`sqlite3` / `osascript` / `sips`).
pub const DEFAULT_NATIVE_CMD_TIMEOUT: Duration = Duration::from_secs(30);

/// Hard upper bound on stdout collected from a single native helper invocation (16 MiB).
pub const MAX_NATIVE_CMD_STDOUT_BYTES: usize = 16 * 1024 * 1024;

/// Hard upper bound on stderr inspected in memory for diagnostic error classification (64 KiB).
const MAX_NATIVE_CMD_STDERR_BYTES: usize = 64 * 1024;

/// Error returned by native command execution, carrying only sanitized codes and messages.
#[derive(Debug, Clone)]
pub struct NativeCmdError {
    pub code: String,
    pub message: String,
}

impl NativeCmdError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn into_core_error(self) -> CoreError {
        match self.code.as_str() {
            "automation_denied" | "permission_denied" | "messages_platform_unsupported" => {
                CoreError::forbidden(self.code, self.message)
            }
            "chat_not_found" => CoreError::not_found(self.code, self.message),
            "imessage_send_invalid" | "imessage_attachments_too_large" => {
                CoreError::validation(self.code, self.message)
            }
            "cancelled" | "send_cancelled_before_dispatch" | "messages_off" => {
                CoreError::conflict(self.code, self.message)
            }
            _ => CoreError::unavailable(self.code, self.message),
        }
    }
}

/// Injectable OS command runner so all host-bridge logic is deterministically unit-testable.
#[async_trait]
pub trait NativeCommandRunner: Send + Sync {
    async fn run(
        &self,
        program: &str,
        args: &[String],
        stdin_bytes: Option<&[u8]>,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<String, NativeCmdError>;
}

/// Production OS process runner using `tokio::process::Command` with bounded output capture
/// and sanitized error classification (never echoing raw stderr/stdout that may contain
/// recipients, message bodies, or local paths).
#[derive(Debug, Clone, Copy)]
pub struct SystemCommandRunner {
    max_stdout_bytes: usize,
}

impl Default for SystemCommandRunner {
    fn default() -> Self {
        Self {
            max_stdout_bytes: MAX_NATIVE_CMD_STDOUT_BYTES,
        }
    }
}

impl SystemCommandRunner {
    pub fn with_max_stdout_bytes(max_stdout_bytes: usize) -> Self {
        Self { max_stdout_bytes }
    }
}

async fn read_bounded<R: AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> Result<(Vec<u8>, bool), std::io::Error> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader.read(&mut chunk).await?;
        if n == 0 {
            return Ok((out, false));
        }
        if out.len().saturating_add(n) > limit {
            let take = limit.saturating_sub(out.len());
            out.extend_from_slice(&chunk[..take]);
            return Ok((out, true));
        }
        out.extend_from_slice(&chunk[..n]);
    }
}

/// Classify a non-zero exit from a native macOS helper into a sanitized [`NativeCmdError`]
/// without leaking raw stderr/stdout strings into logs, tool results, or card metadata.
pub(crate) fn sanitize_command_failure(
    program: &str,
    exit_code: Option<i32>,
    stderr_sample: &str,
) -> NativeCmdError {
    let helper = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("helper");

    if stderr_sample.contains("-1743") {
        return NativeCmdError::new(
            "automation_denied",
            "macOS Automation access to Messages was refused (-1743).",
        );
    }
    if stderr_sample.contains("-1728") {
        return NativeCmdError::new(
            "chat_not_found",
            "Requested Messages recipient or conversation was not found (-1728).",
        );
    }
    if stderr_sample.contains("authorization denied")
        || stderr_sample.contains("unable to open database")
        || stderr_sample.contains("operation not permitted")
    {
        return NativeCmdError::new(
            "permission_denied",
            format!(
                "Native helper '{helper}' lacked macOS permission to access the target resource."
            ),
        );
    }

    let code_label = exit_code
        .map(|c| c.to_string())
        .unwrap_or_else(|| "signal".to_owned());
    NativeCmdError::new(
        "native_command_failed",
        format!("Native helper '{helper}' exited with status {code_label}."),
    )
}

#[async_trait]
impl NativeCommandRunner for SystemCommandRunner {
    async fn run(
        &self,
        program: &str,
        args: &[String],
        stdin_bytes: Option<&[u8]>,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<String, NativeCmdError> {
        if cancel.is_cancelled() {
            return Err(NativeCmdError::new("cancelled", "Operation was cancelled."));
        }

        let helper = Path::new(program)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("helper");

        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if stdin_bytes.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }

        let mut child = cmd.spawn().map_err(|_| {
            NativeCmdError::new(
                "native_command_failed",
                format!("Could not start native helper '{helper}'."),
            )
        })?;

        if let Some(input) = stdin_bytes
            && let Some(mut stdin) = child.stdin.take()
        {
            stdin.write_all(input).await.map_err(|_| {
                NativeCmdError::new(
                    "native_command_failed",
                    format!("Could not write input to native helper '{helper}'."),
                )
            })?;
            drop(stdin);
        }

        let stdout_pipe = child.stdout.take().ok_or_else(|| {
            NativeCmdError::new(
                "native_command_failed",
                format!("Missing stdout pipe for native helper '{helper}'."),
            )
        })?;
        let stderr_pipe = child.stderr.take().ok_or_else(|| {
            NativeCmdError::new(
                "native_command_failed",
                format!("Missing stderr pipe for native helper '{helper}'."),
            )
        })?;

        let max_stdout = self.max_stdout_bytes;
        let run_future = async move {
            let stdout_task = tokio::spawn(read_bounded(stdout_pipe, max_stdout));
            let stderr_task = tokio::spawn(read_bounded(stderr_pipe, MAX_NATIVE_CMD_STDERR_BYTES));

            let (stdout_bytes, stdout_overflow) = stdout_task
                .await
                .map_err(|_| {
                    NativeCmdError::new(
                        "native_command_failed",
                        format!("Reading stdout from '{helper}' was interrupted."),
                    )
                })?
                .map_err(|_| {
                    NativeCmdError::new(
                        "native_command_failed",
                        format!("Failed reading stdout from '{helper}'."),
                    )
                })?;

            if stdout_overflow {
                let _ = child.kill().await;
                let _ = child.wait().await;
                stderr_task.abort();
                return Err(NativeCmdError::new(
                    "native_output_too_large",
                    format!(
                        "Native helper '{helper}' exceeded the {max_stdout}-byte output ceiling."
                    ),
                ));
            }

            let status = child.wait().await.map_err(|_| {
                NativeCmdError::new(
                    "native_command_failed",
                    format!("Waiting for native helper '{helper}' failed."),
                )
            })?;

            let stderr_bytes = stderr_task
                .await
                .ok()
                .and_then(Result::ok)
                .map(|(b, _)| b)
                .unwrap_or_default();

            if !status.success() {
                let stderr_text = String::from_utf8_lossy(&stderr_bytes);
                return Err(sanitize_command_failure(
                    program,
                    status.code(),
                    &stderr_text,
                ));
            }

            Ok(String::from_utf8_lossy(&stdout_bytes).into_owned())
        };

        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                Err(NativeCmdError::new("cancelled", "Operation was cancelled."))
            }
            res = tokio::time::timeout(timeout, run_future) => {
                match res {
                    Ok(inner) => inner,
                    Err(_) => Err(NativeCmdError::new(
                        "native_command_timeout",
                        format!("Native helper '{helper}' timed out after {}s.", timeout.as_secs()),
                    )),
                }
            }
        }
    }
}

/// Escape a string literal for SQLite single-quoted SQL text.
pub fn sql_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("''");
        } else if ch != '\0' {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Execute a read-only SQLite query returning JSON rows via the system `sqlite3` binary.
///
/// Always passes `-batch -init /dev/null -readonly -json` and `PRAGMA query_only = ON` so any
/// user `~/.sqliterc` cannot corrupt JSON output and the database is never opened writable.
pub async fn sqlite_query_readonly(
    runner: &dyn NativeCommandRunner,
    db_path: &Path,
    sql: &str,
    cancel: &CancellationToken,
) -> Result<Vec<Value>, NativeCmdError> {
    let sqlite_bin = if Path::new("/usr/bin/sqlite3").exists() {
        "/usr/bin/sqlite3"
    } else {
        "sqlite3"
    };
    let uri = format!(
        "file:{}?mode=ro",
        db_path
            .to_string_lossy()
            .replace('%', "%25")
            .replace('?', "%3F")
            .replace('#', "%23")
    );
    let script = format!(".timeout 5000\nPRAGMA query_only = ON;\n{sql};\n");
    let args = vec![
        "-batch".to_owned(),
        "-init".to_owned(),
        "/dev/null".to_owned(),
        "-readonly".to_owned(),
        "-json".to_owned(),
        uri,
    ];
    let stdout = runner
        .run(
            sqlite_bin,
            &args,
            Some(script.as_bytes()),
            DEFAULT_NATIVE_CMD_TIMEOUT,
            cancel,
        )
        .await?;
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
        NativeCmdError::new(
            "sqlite_parse_failed",
            "Read-only SQLite helper returned malformed JSON output.",
        )
    })?;
    match parsed {
        Value::Array(rows) => Ok(rows),
        _ => Ok(Vec::new()),
    }
}
