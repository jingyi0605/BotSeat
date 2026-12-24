//! Repository operations for `outcome_threads`, `outcome_thread_turns`, and `bot_run_leases`.

use botseat_core::enums::OutcomeThreadRole;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{OutcomeThread, OutcomeThreadTurn};
use serde_json::Value;
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::repos::outcome::OutcomeRepo;

/// Maximum concurrent active turns per thread role (`planner` / `reviewer`) per `FP-039` Req 2.2.
pub const MAX_CONCURRENT_TURNS_PER_ROLE: i64 = 5;

impl OutcomeRepo {
    /// Get or create the unique `(outcome_id, role)` thread inside a transaction.
    pub async fn get_or_create_thread_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        outcome_id: Uuid,
        role: OutcomeThreadRole,
        bot_id: Option<Uuid>,
    ) -> Result<OutcomeThread, DbError> {
        if let Some(existing) = sqlx::query(
            r#"
            SELECT id, outcome_id, bot_id, role, status, created_at, updated_at
            FROM outcome_threads
            WHERE outcome_id = $1 AND role = $2
            ORDER BY created_at ASC
            LIMIT 1
            "#,
        )
        .bind(outcome_id)
        .bind(role.as_str())
        .fetch_optional(&mut **tx)
        .await?
        {
            return row_to_thread(&existing);
        }

        let id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO outcome_threads (id, outcome_id, bot_id, role, status, created_at, updated_at)
            VALUES ($1, $2, $3, $4, 'active', now(), now())
            RETURNING id, outcome_id, bot_id, role, status, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(outcome_id)
        .bind(bot_id)
        .bind(role.as_str())
        .fetch_one(&mut **tx)
        .await?;
        row_to_thread(&row)
    }

    pub async fn list_threads_for_outcome(
        &self,
        outcome_id: Uuid,
    ) -> Result<Vec<OutcomeThread>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, outcome_id, bot_id, role, status, created_at, updated_at
            FROM outcome_threads
            WHERE outcome_id = $1
            ORDER BY created_at ASC
            "#,
        )
        .bind(outcome_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_thread).collect()
    }

    pub async fn list_turns_for_thread(
        &self,
        thread_id: Uuid,
    ) -> Result<Vec<OutcomeThreadTurn>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, thread_id, sequence, run_id, client_request_id, purpose, status, payload, created_at, updated_at
            FROM outcome_thread_turns
            WHERE thread_id = $1
            ORDER BY sequence ASC
            "#,
        )
        .bind(thread_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_turn).collect()
    }

    pub async fn get_turn(&self, turn_id: Uuid) -> Result<Option<OutcomeThreadTurn>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, thread_id, sequence, run_id, client_request_id, purpose, status, payload, created_at, updated_at
            FROM outcome_thread_turns
            WHERE id = $1
            "#,
        )
        .bind(turn_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_turn).transpose()
    }

    /// Append a new turn to `outcome_thread_turns` with monotonic sequence and `(thread_id, client_request_id)` dedupe.
    pub async fn append_turn_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        thread_id: Uuid,
        run_id: Option<Uuid>,
        client_request_id: Option<&str>,
        purpose: &str,
        status: &str,
        payload: &Value,
    ) -> Result<OutcomeThreadTurn, DbError> {
        if let Some(req_id) = client_request_id
            && let Some(existing) = sqlx::query(
                r#"
                SELECT id, thread_id, sequence, run_id, client_request_id, purpose, status, payload, created_at, updated_at
                FROM outcome_thread_turns
                WHERE thread_id = $1 AND client_request_id = $2
                "#,
            )
            .bind(thread_id)
            .bind(req_id)
            .fetch_optional(&mut **tx)
            .await?
        {
            return row_to_turn(&existing);
        }

        let next_seq: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sequence), 0) + 1 FROM outcome_thread_turns WHERE thread_id = $1",
        )
        .bind(thread_id)
        .fetch_one(&mut **tx)
        .await?;

        let id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO outcome_thread_turns (
                id, thread_id, sequence, run_id, client_request_id, purpose, status, payload, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, now(), now())
            RETURNING id, thread_id, sequence, run_id, client_request_id, purpose, status, payload, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(thread_id)
        .bind(next_seq)
        .bind(run_id)
        .bind(client_request_id)
        .bind(purpose)
        .bind(status)
        .bind(payload)
        .fetch_one(&mut **tx)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(
                e,
                "idempotency_conflict",
                "Duplicate turn run_id or (thread_id, client_request_id)",
            )
        })?;
        row_to_turn(&row)
    }

    pub async fn update_turn_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        turn_id: Uuid,
        status: &str,
        payload: &Value,
    ) -> Result<OutcomeThreadTurn, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE outcome_thread_turns
            SET status = $2,
                payload = $3,
                updated_at = now()
            WHERE id = $1
            RETURNING id, thread_id, sequence, run_id, client_request_id, purpose, status, payload, created_at, updated_at
            "#,
        )
        .bind(turn_id)
        .bind(status)
        .bind(payload)
        .fetch_one(&mut **tx)
        .await?;
        row_to_turn(&row)
    }

    /// Count active (`running`) turns across all outcomes for a given role (`planner` / `reviewer`).
    pub async fn count_running_turns_by_role(
        &self,
        role: OutcomeThreadRole,
    ) -> Result<i64, DbError> {
        let count: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)::bigint
            FROM outcome_thread_turns t
            INNER JOIN outcome_threads th ON th.id = t.thread_id
            WHERE th.role = $1 AND t.status = 'running'
            "#,
        )
        .bind(role.as_str())
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }

    /// Atomically claim a `planner`/`reviewer` thread turn slot under a global transaction advisory lock:
    /// checks total `running` turns across `planner + reviewer` < `MAX_CONCURRENT_TURNS_PER_ROLE` (5)
    /// and transitions `turn_id` to `'running'` inside the same locked transaction (`P1-3`).
    /// Returns `Ok(true)` if the slot was claimed, `Ok(false)` if the pool is at capacity.
    pub async fn try_claim_thread_turn_slot(&self, turn_id: Option<Uuid>) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext('outcome-thread-pool'))")
            .execute(&mut *tx)
            .await?;

        let running_total: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)::bigint
            FROM outcome_thread_turns t
            INNER JOIN outcome_threads th ON th.id = t.thread_id
            WHERE th.role IN ('planner', 'reviewer')
              AND t.status = 'running'
              AND ($1::uuid IS NULL OR t.id <> $1)
            "#,
        )
        .bind(turn_id)
        .fetch_one(&mut *tx)
        .await?;

        if running_total >= MAX_CONCURRENT_TURNS_PER_ROLE {
            tx.commit().await?;
            return Ok(false);
        }

        if let Some(tid) = turn_id {
            sqlx::query(
                r#"
                UPDATE outcome_thread_turns
                SET status = 'running',
                    updated_at = now()
                WHERE id = $1
                  AND status IN ('queued', 'awaiting_runtime', 'running', 'failed')
                "#,
            )
            .bind(tid)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(true)
    }

    /// Lookup a turn along with its owning thread's `outcome_id` and `role` (`P1-4`).
    pub async fn get_turn_with_thread_info(
        &self,
        turn_id: Uuid,
    ) -> Result<Option<(OutcomeThreadTurn, Uuid, OutcomeThreadRole)>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT t.id, t.thread_id, t.sequence, t.run_id, t.client_request_id, t.purpose,
                   t.status, t.payload, t.created_at, t.updated_at,
                   th.outcome_id, th.role
            FROM outcome_thread_turns t
            INNER JOIN outcome_threads th ON th.id = t.thread_id
            WHERE t.id = $1
            "#,
        )
        .bind(turn_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };
        let turn = row_to_turn(&r)?;
        let outcome_id: Uuid = r.try_get("outcome_id")?;
        let role: OutcomeThreadRole = r.try_get::<String, _>("role")?.parse()?;
        Ok(Some((turn, outcome_id, role)))
    }

    /// Acquire a scoped `bot_run_leases(bot_id, scope)` lease, supporting concurrent
    /// `foreground` + `outcome:<id>` + `outcome-thread:<id>` leases on the same Bot.
    pub async fn acquire_bot_scope_lease(
        &self,
        bot_id: Uuid,
        scope: &str,
        run_id: Uuid,
        worker_id: &str,
        lease_secs: i64,
    ) -> Result<Option<Uuid>, DbError> {
        let lease_token = new_uuid_v7();
        let secs = lease_secs.max(10) as f64;
        let acquired: Option<Uuid> = sqlx::query_scalar(
            r#"
            INSERT INTO bot_run_leases (bot_id, scope, run_id, lease_token, owner_worker_id, expires_at, updated_at)
            VALUES ($1, $2, $3, $4, $5, now() + make_interval(secs => $6), now())
            ON CONFLICT (bot_id, scope) DO UPDATE SET
                run_id = EXCLUDED.run_id,
                lease_token = EXCLUDED.lease_token,
                owner_worker_id = EXCLUDED.owner_worker_id,
                expires_at = EXCLUDED.expires_at,
                updated_at = now()
            WHERE bot_run_leases.expires_at < now()
            RETURNING lease_token
            "#,
        )
        .bind(bot_id)
        .bind(scope)
        .bind(run_id)
        .bind(lease_token)
        .bind(worker_id)
        .bind(secs)
        .fetch_optional(&self.pool)
        .await?;
        Ok(acquired)
    }

    pub async fn release_bot_scope_lease(
        &self,
        bot_id: Uuid,
        scope: &str,
        lease_token: Uuid,
    ) -> Result<(), DbError> {
        sqlx::query(
            "DELETE FROM bot_run_leases WHERE bot_id = $1 AND scope = $2 AND lease_token = $3",
        )
        .bind(bot_id)
        .bind(scope)
        .bind(lease_token)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn row_to_thread(r: &sqlx::postgres::PgRow) -> Result<OutcomeThread, DbError> {
    Ok(OutcomeThread {
        id: r.try_get("id")?,
        outcome_id: r.try_get("outcome_id")?,
        bot_id: r.try_get("bot_id")?,
        role: r.try_get::<String, _>("role")?.parse()?,
        status: r.try_get("status")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_turn(r: &sqlx::postgres::PgRow) -> Result<OutcomeThreadTurn, DbError> {
    Ok(OutcomeThreadTurn {
        id: r.try_get("id")?,
        thread_id: r.try_get("thread_id")?,
        sequence: r.try_get("sequence")?,
        run_id: r.try_get("run_id")?,
        client_request_id: r.try_get("client_request_id")?,
        purpose: r.try_get("purpose")?,
        status: r.try_get("status")?,
        payload: r.try_get("payload")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
