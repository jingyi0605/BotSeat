//! Orphaned subagent crash recovery reconciler (`FP-035`).

use botseat_db::{DbError, Spec005GroupRepo};
use sqlx::PgPool;

/// Scan for running subagents whose lease expired or disappeared after a worker/computer crash,
/// retrying up to 3 attempts or settling to `failed` and emitting `subagent.failed` to wake parent.
pub async fn reconcile_orphan_subagents(
    pool: &PgPool,
    stale_after_secs: i64,
) -> Result<(u64, u64), DbError> {
    let repo = Spec005GroupRepo::new(pool.clone());
    repo.reconcile_orphan_subagents(stale_after_secs).await
}
