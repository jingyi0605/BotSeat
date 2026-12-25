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
use tokio::io::AsyncWriteExt;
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

/// Default command timeout for native helper invocations (sqlite3 / osascript / sips).
pub const DEFAULT_NATIVE_CMD_TIMEOUT: Duration = Duration::from_secs(30);

/// Error returned by native command execution, distinguishing automation denial (`-1743`).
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
            "cancelled" => CoreError::conflict("cancelled", self.message),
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

/// Production OS process runner using `tokio::process::Command`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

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
            return Err(NativeCmdError::new("cancelled", "Operation cancelled"));
        }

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

        let mut child = cmd.spawn().map_err(|e| {
            NativeCmdError::new(
                "native_command_failed",
                format!("Failed to spawn {program}: {e}"),
            )
        })?;

        if let Some(input) = stdin_bytes
            && let Some(mut stdin) = child.stdin.take()
        {
            stdin.write_all(input).await.map_err(|e| {
                NativeCmdError::new(
                    "native_command_failed",
                    format!("Failed writing stdin: {e}"),
                )
            })?;
            drop(stdin);
        }

        let output = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                // `kill_on_drop(true)` terminates the spawned child when the select future drops.
                return Err(NativeCmdError::new("cancelled", "Operation cancelled"));
            }
            res = tokio::time::timeout(timeout, child.wait_with_output()) => {
                match res {
                    Ok(Ok(out)) => out,
                    Ok(Err(e)) => {
                        return Err(NativeCmdError::new(
                            "native_command_failed",
                            format!("Command {program} failed: {e}"),
                        ));
                    }
                    Err(_) => {
                        return Err(NativeCmdError::new(
                            "native_command_timeout",
                            format!("Command {program} timed out after {}s", timeout.as_secs()),
                        ));
                    }
                }
            }
        };

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let detail = if !stderr.is_empty() {
                stderr
            } else if !stdout.is_empty() {
                stdout
            } else {
                format!("{program} exited with status {}", output.status)
            };
            return Err(NativeCmdError::new("native_command_failed", detail));
        }

        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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
/// Always passes `-readonly`, `-json`, and `PRAGMA query_only = ON` so the target database
/// (e.g. `~/Library/Messages/chat.db` or `TCC.db`) is never modified or locked for writes.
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
    let args = vec!["-readonly".to_owned(), "-json".to_owned(), uri];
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
    let parsed: Value = serde_json::from_str(trimmed).map_err(|e| {
        NativeCmdError::new(
            "sqlite_parse_failed",
            format!("Failed to parse sqlite3 JSON output: {e}"),
        )
    })?;
    match parsed {
        Value::Array(rows) => Ok(rows),
        _ => Ok(Vec::new()),
    }
}
