//! Strictly commit-ordered event log using transaction-tail `pg_advisory_xact_lock(742300, 1)`
//! and `LISTEN/NOTIFY botseat_events`.

use botseat_core::models::{NewEvent, ProductEvent};
use sqlx::postgres::PgListener;
use sqlx::{PgPool, Postgres, Row, Transaction};

use crate::error::DbError;

/// Advisory lock namespace and key specified by Spec 002 §2.3.2 for strict commit-ordered sequencing.
pub const EVENTS_ADVISORY_LOCK_KEY1: i32 = 742_300;
pub const EVENTS_ADVISORY_LOCK_KEY2: i32 = 1;

/// PostgreSQL LISTEN/NOTIFY channel name for event wakeup.
pub const EVENTS_NOTIFY_CHANNEL: &str = "botseat_events";

/// Result of querying incremental events after a client cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventWindow {
    Events(Vec<ProductEvent>),
    CursorGap {
        requested_after: i64,
        min_sequence: i64,
        max_sequence: i64,
    },
}

/// Public stream window result with explicit cursor gap reason (`cursor_expired` vs `cursor_ahead`),
/// filtering out internal `outcome.*` fact topics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicEventWindow {
    Events {
        events: Vec<ProductEvent>,
        /// Highest raw sequence scanned (including filtered internal `outcome.*` rows) so
        /// callers can advance their cursor past filtered internal rows without stalling.
        scanned_through: i64,
    },
    CursorExpired {
        oldest_available: Option<i64>,
        latest_available: Option<i64>,
    },
    CursorAhead {
        oldest_available: Option<i64>,
        latest_available: Option<i64>,
    },
}

#[derive(Debug, Clone)]
pub struct EventLogRepo {
    pool: PgPool,
}

impl EventLogRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Append an event at the tail of an existing `READ COMMITTED` business transaction right before `commit()`.
    /// Acquires `pg_advisory_xact_lock(742300, 1)` so the assigned `sequence` is strictly
    /// monotonic in commit order, eliminating out-of-order visibility gaps under concurrency.
    /// Note: MUST be invoked inside `READ COMMITTED` transactions (default in PostgreSQL),
    /// NOT `REPEATABLE READ` / `SERIALIZABLE`, so `MAX(sequence)` sees the latest committed row
    /// immediately after acquiring the advisory lock.
    pub async fn append_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        event: &NewEvent,
    ) -> Result<ProductEvent, DbError> {
        sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
            .bind(EVENTS_ADVISORY_LOCK_KEY1)
            .bind(EVENTS_ADVISORY_LOCK_KEY2)
            .execute(&mut **tx)
            .await?;

        let next_seq: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(sequence), 0) + 1 FROM events")
            .fetch_one(&mut **tx)
            .await?;

        let row = sqlx::query(
            r#"
            INSERT INTO events (sequence, topic, entity_id, payload, created_at)
            VALUES ($1, $2, $3, $4, now())
            RETURNING sequence, topic, entity_id, payload, created_at
            "#,
        )
        .bind(next_seq)
        .bind(&event.topic)
        .bind(&event.entity_id)
        .bind(&event.payload)
        .fetch_one(&mut **tx)
        .await?;

        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(EVENTS_NOTIFY_CHANNEL)
            .bind(next_seq.to_string())
            .execute(&mut **tx)
            .await?;

        Ok(ProductEvent {
            sequence: row.try_get("sequence")?,
            topic: row.try_get("topic")?,
            entity_id: row.try_get("entity_id")?,
            payload: row.try_get("payload")?,
            created_at: row.try_get("created_at")?,
        })
    }

    /// Convenience helper appending a single event in its own transaction.
    pub async fn append(&self, event: &NewEvent) -> Result<ProductEvent, DbError> {
        let mut tx = self.pool.begin().await?;
        let created = Self::append_in_tx(&mut tx, event).await?;
        tx.commit().await?;
        Ok(created)
    }

    /// Read up to `limit` (clamped `1..=1000`; HTTP SSE/poll endpoints typically pass `64`)
    /// events with `sequence > after_sequence`.
    /// Returns `EventWindow::CursorGap` (signaling `snapshot.required`) when `after_sequence > max_seq`
    /// or when retention pruned past `after_sequence` (`min_seq > 1 && after_sequence < min_seq - 1`).
    pub async fn read_after(
        &self,
        after_sequence: i64,
        limit: i64,
    ) -> Result<EventWindow, DbError> {
        let clamped_limit = limit.clamp(1, 1000);

        let bounds =
            sqlx::query("SELECT MIN(sequence) AS min_seq, MAX(sequence) AS max_seq FROM events")
                .fetch_one(&self.pool)
                .await?;

        let min_seq: Option<i64> = bounds.try_get("min_seq")?;
        let max_seq: Option<i64> = bounds.try_get("max_seq")?;

        match (min_seq, max_seq) {
            (None, None) => {
                if after_sequence > 0 {
                    return Ok(EventWindow::CursorGap {
                        requested_after: after_sequence,
                        min_sequence: 0,
                        max_sequence: 0,
                    });
                }
                return Ok(EventWindow::Events(Vec::new()));
            }
            (Some(min_s), Some(max_s)) => {
                if after_sequence > max_s || (min_s > 1 && after_sequence < min_s - 1) {
                    return Ok(EventWindow::CursorGap {
                        requested_after: after_sequence,
                        min_sequence: min_s,
                        max_sequence: max_s,
                    });
                }
            }
            _ => {}
        }

        let rows = sqlx::query(
            r#"
            SELECT sequence, topic, entity_id, payload, created_at
            FROM events
            WHERE sequence > $1
            ORDER BY sequence ASC
            LIMIT $2
            "#,
        )
        .bind(after_sequence)
        .bind(clamped_limit)
        .fetch_all(&self.pool)
        .await?;

        let events = rows
            .iter()
            .map(|r| -> Result<ProductEvent, DbError> {
                Ok(ProductEvent {
                    sequence: r.try_get("sequence")?,
                    topic: r.try_get("topic")?,
                    entity_id: r.try_get("entity_id")?,
                    payload: r.try_get("payload")?,
                    created_at: r.try_get("created_at")?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(EventWindow::Events(events))
    }

    /// Read up to `limit` (clamped `1..=64`) public events (`topic NOT LIKE 'outcome.%'`)
    /// after `after_sequence`, distinguishing `cursor_expired` vs `cursor_ahead`.
    /// Computes `oldest_available` strictly over public topics (`topic NOT LIKE 'outcome.%'`)
    /// so retained internal `outcome.*` evidence rows never mask `cursor_expired` for public clients.
    pub async fn read_public_after(
        &self,
        after_sequence: i64,
        limit: i64,
    ) -> Result<PublicEventWindow, DbError> {
        let clamped_limit = limit.clamp(1, 64);

        let bounds = sqlx::query(
            r#"
            SELECT MIN(sequence) FILTER (WHERE topic NOT LIKE 'outcome.%') AS min_pub_seq,
                   MAX(sequence) AS max_seq
            FROM events
            "#,
        )
        .fetch_one(&self.pool)
        .await?;

        let min_pub_seq: Option<i64> = bounds.try_get("min_pub_seq")?;
        let max_seq: Option<i64> = bounds.try_get("max_seq")?;

        match (min_pub_seq, max_seq) {
            (_, None) => {
                if after_sequence > 0 {
                    return Ok(PublicEventWindow::CursorAhead {
                        oldest_available: None,
                        latest_available: None,
                    });
                }
                return Ok(PublicEventWindow::Events {
                    events: Vec::new(),
                    scanned_through: 0,
                });
            }
            (min_pub, Some(max_s)) => {
                if after_sequence > max_s {
                    return Ok(PublicEventWindow::CursorAhead {
                        oldest_available: min_pub,
                        latest_available: Some(max_s),
                    });
                }
                if let Some(min_s) = min_pub
                    && after_sequence > 0
                    && after_sequence < min_s - 1
                {
                    return Ok(PublicEventWindow::CursorExpired {
                        oldest_available: Some(min_s),
                        latest_available: Some(max_s),
                    });
                }
            }
        }

        let rows = sqlx::query(
            r#"
            SELECT sequence, topic, entity_id, payload, created_at
            FROM events
            WHERE sequence > $1
              AND topic NOT LIKE 'outcome.%'
            ORDER BY sequence ASC
            LIMIT $2
            "#,
        )
        .bind(after_sequence)
        .bind(clamped_limit)
        .fetch_all(&self.pool)
        .await?;

        let events = rows
            .iter()
            .map(|r| -> Result<ProductEvent, DbError> {
                Ok(ProductEvent {
                    sequence: r.try_get("sequence")?,
                    topic: r.try_get("topic")?,
                    entity_id: r.try_get("entity_id")?,
                    payload: r.try_get("payload")?,
                    created_at: r.try_get("created_at")?,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        let scanned_through = events
            .last()
            .map(|e| e.sequence)
            .or(max_seq)
            .unwrap_or(after_sequence);

        Ok(PublicEventWindow::Events {
            events,
            scanned_through,
        })
    }

    /// Prune old events keeping at least the latest `keep_latest` rows (default `100_000`),
    /// while exempting `outcome.*` evidence source events whose outcome is not yet accepted/archived.
    pub async fn prune_events(&self, keep_latest: i64) -> Result<u64, DbError> {
        let keep = keep_latest.max(1);
        let max_seq: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(sequence), 0) FROM events")
            .fetch_one(&self.pool)
            .await?;
        let cutoff = max_seq.saturating_sub(keep);
        if cutoff <= 0 {
            return Ok(0);
        }

        let res = sqlx::query(
            r#"
            DELETE FROM events e
            WHERE e.sequence <= $1
              AND NOT (
                  e.topic LIKE 'outcome.%'
                  AND EXISTS (
                      SELECT 1
                      FROM outcomes o
                      WHERE o.id::text = e.entity_id
                        AND o.accepted_at IS NULL
                        AND o.archived_at IS NULL
                  )
              )
            "#,
        )
        .bind(cutoff)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Return current high-water mark sequence (0 when empty).
    pub async fn current_sequence(&self) -> Result<i64, DbError> {
        let seq: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(sequence), 0) FROM events")
            .fetch_one(&self.pool)
            .await?;
        Ok(seq)
    }

    /// Subscribe to `NOTIFY botseat_events` for low-latency event wakeup.
    pub async fn listen(&self) -> Result<PgListener, DbError> {
        let mut listener = PgListener::connect_with(&self.pool).await?;
        listener.listen(EVENTS_NOTIFY_CHANNEL).await?;
        Ok(listener)
    }
}
