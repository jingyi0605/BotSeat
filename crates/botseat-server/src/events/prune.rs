//! Event retention pruning keeping the latest 100,000 events while exempting unacknowledged
//! Outcome evidence source events.

use botseat_db::{DbError, EventLogRepo};
use sqlx::PgPool;

pub const DEFAULT_EVENT_RETENTION_KEEP: i64 = 100_000;

pub async fn prune_retained_events(pool: &PgPool, keep_latest: i64) -> Result<u64, DbError> {
    EventLogRepo::new(pool.clone())
        .prune_events(keep_latest)
        .await
}
