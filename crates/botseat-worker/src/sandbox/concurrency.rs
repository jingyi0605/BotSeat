//! Concurrent sandbox resource coordination (`Spec 023` §2.3.3):
//! - Per-task default working directory resolution (`/workspace/tasks/<task_id>` while preserving `/workspace` shared reads)
//! - Cross-worker PostgreSQL session-level advisory locks (dedicated connection, never reusing `bot_run_leases.run_id`)
//!   for workspace archive init-once/export serialization, shared-file write serialization, and GUI/browser exclusivity.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use botseat_core::CoreError;
use sqlx::PgPool;
use sqlx::Postgres;
use sqlx::pool::PoolConnection;
use tokio_util::sync::CancellationToken;
use tracing::warn;

pub const WORKSPACE_ARCHIVE_LOCK_NS: i32 = 742_321;
pub const SHARED_FILE_WRITE_LOCK_NS: i32 = 742_322;
pub const GUI_RESOURCE_LOCK_NS: i32 = 742_323;

/// Deterministic 32-bit FNV-1a hash for mapping arbitrary resource keys to PostgreSQL advisory lock sub-keys.
pub fn lock_subkey(resource: &str) -> i32 {
    let mut hash: u32 = 0x811c_9dc5;
    for b in resource.as_bytes() {
        hash ^= u32::from(*b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash as i32
}

/// Normalize a path string lexically and anchor relative paths against `default_working_directory`
/// (e.g. `/workspace/tasks/<task_id>`). Absolute paths (e.g. `/workspace/shared.txt`) remain shared.
pub fn resolve_task_scoped_path(raw_path: &str, default_working_directory: Option<&str>) -> String {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return default_working_directory.unwrap_or(".").to_owned();
    }
    let combined = if trimmed.starts_with('/') {
        PathBuf::from(trimmed)
    } else if let Some(base) = default_working_directory
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if trimmed == "." {
            PathBuf::from(base)
        } else {
            PathBuf::from(base).join(trimmed)
        }
    } else {
        return trimmed.to_owned();
    };
    normalize_lexical_path(&combined)
}

/// Lexically normalize `.` and `..` segments without hitting the host filesystem.
pub fn normalize_lexical_path(path: &Path) -> String {
    let mut stack: Vec<String> = Vec::new();
    let is_abs = path.is_absolute();
    for comp in path.components() {
        match comp {
            Component::RootDir => {}
            Component::CurDir => {}
            Component::ParentDir => {
                if !stack.is_empty() {
                    stack.pop();
                }
            }
            Component::Normal(seg) => {
                stack.push(seg.to_string_lossy().into_owned());
            }
            Component::Prefix(p) => {
                stack.push(p.as_os_str().to_string_lossy().into_owned());
            }
        }
    }
    if is_abs {
        format!("/{}", stack.join("/"))
    } else if stack.is_empty() {
        ".".to_owned()
    } else {
        stack.join("/")
    }
}

/// In-process record of bot workspaces already hydrated into live containers so concurrent
/// cold-start workers import `workspace.tar.gz` at most once.
fn hydrated_bots() -> &'static Mutex<HashSet<String>> {
    static SET: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn mark_workspace_hydrated(bot_id: &str) {
    if let Ok(mut guard) = hydrated_bots().lock() {
        guard.insert(bot_id.to_owned());
    }
}

pub fn is_workspace_hydrated(bot_id: &str) -> bool {
    hydrated_bots()
        .lock()
        .map(|g| g.contains(bot_id))
        .unwrap_or(false)
}

pub fn clear_workspace_hydrated(bot_id: &str) {
    if let Ok(mut guard) = hydrated_bots().lock() {
        guard.remove(bot_id);
    }
}

/// Cross-worker PostgreSQL session-level advisory lock held on a dedicated `PoolConnection`.
/// Call [`release`] for explicit async unlock; dropping the guard also closes/returns cleanly
/// after scheduling unlock or dropping the session lock.
pub struct PgAdvisoryResourceGuard {
    conn: Option<PoolConnection<Postgres>>,
    ns: i32,
    key: i32,
}

impl PgAdvisoryResourceGuard {
    /// Non-blocking acquire (`pg_try_advisory_lock`). Returns `Ok(None)` immediately if another
    /// worker currently holds `(ns, key)`.
    pub async fn try_acquire(
        pool: &PgPool,
        ns: i32,
        resource_key: &str,
    ) -> Result<Option<Self>, CoreError> {
        let key = lock_subkey(resource_key);
        let mut conn = pool.acquire().await.map_err(|e| {
            CoreError::unavailable("resource_lock_pool_error", format!("Pool error: {e}"))
        })?;
        let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1, $2)")
            .bind(ns)
            .bind(key)
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| {
                CoreError::unavailable("resource_lock_error", format!("Advisory lock error: {e}"))
            })?;
        if acquired {
            Ok(Some(Self {
                conn: Some(conn),
                ns,
                key,
            }))
        } else {
            drop(conn);
            Ok(None)
        }
    }

    /// Acquire with bounded retry polling that respects `cancel`, releasing the pool connection
    /// between polls so contested waiters never starve the database connection pool.
    pub async fn acquire_with_wait(
        pool: &PgPool,
        ns: i32,
        resource_key: &str,
        max_wait: Duration,
        cancel: &CancellationToken,
        busy_code: &'static str,
        busy_message: &str,
    ) -> Result<Self, CoreError> {
        let deadline = tokio::time::Instant::now() + max_wait;
        loop {
            if cancel.is_cancelled() {
                return Err(CoreError::unavailable(
                    "resource_lock_cancelled",
                    "Cancelled while waiting for shared resource",
                ));
            }
            if let Some(guard) = Self::try_acquire(pool, ns, resource_key).await? {
                return Ok(guard);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(CoreError::unavailable(busy_code, busy_message));
            }
            tokio::select! {
                _ = cancel.cancelled() => {
                    return Err(CoreError::unavailable(
                        "resource_lock_cancelled",
                        "Cancelled while waiting for shared resource",
                    ));
                }
                _ = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        }
    }

    /// Explicitly unlock the PostgreSQL session advisory lock before returning the connection to the pool.
    pub async fn release(mut self) {
        if let Some(mut conn) = self.conn.take() {
            let _ = sqlx::query("SELECT pg_advisory_unlock($1, $2)")
                .bind(self.ns)
                .bind(self.key)
                .execute(&mut *conn)
                .await;
        }
    }
}

impl Drop for PgAdvisoryResourceGuard {
    fn drop(&mut self) {
        if let Some(mut conn) = self.conn.take() {
            let ns = self.ns;
            let key = self.key;
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    if let Err(err) = sqlx::query("SELECT pg_advisory_unlock($1, $2)")
                        .bind(ns)
                        .bind(key)
                        .execute(&mut *conn)
                        .await
                    {
                        warn!(ns, key, error = %err, "Failed async advisory unlock on drop");
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_task_scoped_relative_paths_and_preserves_shared_workspace_paths() {
        let base = Some("/workspace/tasks/task-123");
        assert_eq!(
            resolve_task_scoped_path("report.md", base),
            "/workspace/tasks/task-123/report.md"
        );
        assert_eq!(
            resolve_task_scoped_path("./sub/../out.csv", base),
            "/workspace/tasks/task-123/out.csv"
        );
        assert_eq!(
            resolve_task_scoped_path(".", base),
            "/workspace/tasks/task-123"
        );
        assert_eq!(
            resolve_task_scoped_path("/workspace/shared.txt", base),
            "/workspace/shared.txt"
        );
        assert_eq!(resolve_task_scoped_path("notes.txt", None), "notes.txt");
    }

    #[test]
    fn lock_subkey_is_deterministic_and_distinct() {
        assert_eq!(
            lock_subkey("bot-1:/workspace/a.txt"),
            lock_subkey("bot-1:/workspace/a.txt")
        );
        assert_ne!(
            lock_subkey("bot-1:/workspace/a.txt"),
            lock_subkey("bot-1:/workspace/b.txt")
        );
    }
}
