//! Repository operations for `outcome_decisions` (`FP-040`).

use botseat_core::models::OutcomeDecision;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::DbError;
use crate::repos::outcome::OutcomeRepo;

impl OutcomeRepo {
    pub async fn insert_decision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        d: &OutcomeDecision,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO outcome_decisions (
                id, outcome_id, contract_revision_id, run_id, work_item_id, idempotency_key,
                status, reason_code, completed_summary, problem_summary, next_step_summary,
                recommendation, options, resolution, resolved_by, resolved_at, expires_at, created_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6,
                $7, $8, $9, $10, $11,
                $12, $13, $14, $15, $16, $17, $18
            )
            "#,
        )
        .bind(d.id)
        .bind(d.outcome_id)
        .bind(d.contract_revision_id)
        .bind(d.run_id)
        .bind(d.work_item_id)
        .bind(&d.idempotency_key)
        .bind(d.status.as_str())
        .bind(&d.reason_code)
        .bind(&d.completed_summary)
        .bind(&d.problem_summary)
        .bind(&d.next_step_summary)
        .bind(&d.recommendation)
        .bind(&d.options)
        .bind(&d.resolution)
        .bind(&d.resolved_by)
        .bind(d.resolved_at)
        .bind(d.expires_at)
        .bind(d.created_at)
        .execute(&mut **tx)
        .await
        .map_err(|e| {
            DbError::from_sqlx_unique(
                e,
                "active_decision_conflict",
                "Work item already has an active open/presented decision or duplicate idempotency_key",
            )
        })?;
        Ok(())
    }

    /// Transaction-safe idempotent decision insert (`P1-2`):
    /// checks for an existing `idempotency_key` OR active open/presented decision on `work_item_id`
    /// and uses `ON CONFLICT DO NOTHING` so duplicate calls NEVER abort the outer PG transaction.
    /// Returns `Ok(true)` if inserted, `Ok(false)` if already present.
    pub async fn insert_decision_if_absent_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        d: &OutcomeDecision,
    ) -> Result<bool, DbError> {
        if let Some(ref key) = d.idempotency_key {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM outcome_decisions WHERE idempotency_key = $1)",
            )
            .bind(key)
            .fetch_one(&mut **tx)
            .await?;
            if exists {
                return Ok(false);
            }
        }
        if let Some(wid) = d.work_item_id {
            let active_exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM outcome_decisions WHERE work_item_id = $1 AND status IN ('open', 'presented'))",
            )
            .bind(wid)
            .fetch_one(&mut **tx)
            .await?;
            if active_exists {
                return Ok(false);
            }
        }

        let res = sqlx::query(
            r#"
            INSERT INTO outcome_decisions (
                id, outcome_id, contract_revision_id, run_id, work_item_id, idempotency_key,
                status, reason_code, completed_summary, problem_summary, next_step_summary,
                recommendation, options, resolution, resolved_by, resolved_at, expires_at, created_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6,
                $7, $8, $9, $10, $11,
                $12, $13, $14, $15, $16, $17, $18
            )
            ON CONFLICT DO NOTHING
            "#,
        )
        .bind(d.id)
        .bind(d.outcome_id)
        .bind(d.contract_revision_id)
        .bind(d.run_id)
        .bind(d.work_item_id)
        .bind(&d.idempotency_key)
        .bind(d.status.as_str())
        .bind(&d.reason_code)
        .bind(&d.completed_summary)
        .bind(&d.problem_summary)
        .bind(&d.next_step_summary)
        .bind(&d.recommendation)
        .bind(&d.options)
        .bind(&d.resolution)
        .bind(&d.resolved_by)
        .bind(d.resolved_at)
        .bind(d.expires_at)
        .bind(d.created_at)
        .execute(&mut **tx)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    pub async fn get_decision(
        &self,
        decision_id: Uuid,
    ) -> Result<Option<OutcomeDecision>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, outcome_id, contract_revision_id, run_id, work_item_id, idempotency_key,
                   status, reason_code, completed_summary, problem_summary, next_step_summary,
                   recommendation, options, resolution, resolved_by, resolved_at, expires_at, created_at
            FROM outcome_decisions
            WHERE id = $1
            "#,
        )
        .bind(decision_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_decision).transpose()
    }

    pub async fn get_decision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        decision_id: Uuid,
    ) -> Result<Option<OutcomeDecision>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, outcome_id, contract_revision_id, run_id, work_item_id, idempotency_key,
                   status, reason_code, completed_summary, problem_summary, next_step_summary,
                   recommendation, options, resolution, resolved_by, resolved_at, expires_at, created_at
            FROM outcome_decisions
            WHERE id = $1
            "#,
        )
        .bind(decision_id)
        .fetch_optional(&mut **tx)
        .await?;
        row.as_ref().map(row_to_decision).transpose()
    }

    /// Idempotently transition `open` -> `presented` when a client opens decision details.
    pub async fn present_decision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        decision_id: Uuid,
    ) -> Result<Option<OutcomeDecision>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE outcome_decisions
            SET status = CASE WHEN status = 'open' THEN 'presented' ELSE status END
            WHERE id = $1
            RETURNING id, outcome_id, contract_revision_id, run_id, work_item_id, idempotency_key,
                      status, reason_code, completed_summary, problem_summary, next_step_summary,
                      recommendation, options, resolution, resolved_by, resolved_at, expires_at, created_at
            "#,
        )
        .bind(decision_id)
        .fetch_optional(&mut **tx)
        .await?;
        row.as_ref().map(row_to_decision).transpose()
    }

    pub async fn resolve_decision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        decision_id: Uuid,
        resolved_by: &str,
        resolution: &Value,
    ) -> Result<OutcomeDecision, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE outcome_decisions
            SET status = 'resolved',
                resolution = $2,
                resolved_by = $3,
                resolved_at = now()
            WHERE id = $1
            RETURNING id, outcome_id, contract_revision_id, run_id, work_item_id, idempotency_key,
                      status, reason_code, completed_summary, problem_summary, next_step_summary,
                      recommendation, options, resolution, resolved_by, resolved_at, expires_at, created_at
            "#,
        )
        .bind(decision_id)
        .bind(resolution)
        .bind(resolved_by)
        .fetch_one(&mut **tx)
        .await?;
        row_to_decision(&row)
    }

    pub async fn withdraw_decision_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        decision_id: Uuid,
    ) -> Result<OutcomeDecision, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE outcome_decisions
            SET status = 'withdrawn',
                resolved_at = COALESCE(resolved_at, now())
            WHERE id = $1
            RETURNING id, outcome_id, contract_revision_id, run_id, work_item_id, idempotency_key,
                      status, reason_code, completed_summary, problem_summary, next_step_summary,
                      recommendation, options, resolution, resolved_by, resolved_at, expires_at, created_at
            "#,
        )
        .bind(decision_id)
        .fetch_one(&mut **tx)
        .await?;
        row_to_decision(&row)
    }

    /// Withdraw any active `missed_schedule` decision on a work item after its schedule is updated.
    pub async fn close_missed_schedule_decisions_in_tx(
        tx: &mut Transaction<'_, Postgres>,
        work_item_id: Uuid,
    ) -> Result<Vec<Uuid>, DbError> {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"
            UPDATE outcome_decisions
            SET status = 'withdrawn',
                resolved_at = now()
            WHERE work_item_id = $1
              AND reason_code = 'missed_schedule'
              AND status IN ('open', 'presented')
            RETURNING id
            "#,
        )
        .bind(work_item_id)
        .fetch_all(&mut **tx)
        .await?;
        Ok(ids)
    }

    /// Expire all overdue open/presented decisions (`expires_at <= now()`), returning
    /// `(decision_id, outcome_id, work_item_id, contract_revision_id, reason_code)` so callers
    /// can emit `outcome.decision.closed` events and safely park/wake waiting work items (`P1-5`, `R-3`).
    pub async fn expire_overdue_decisions(
        &self,
    ) -> Result<Vec<(Uuid, Uuid, Option<Uuid>, Uuid, String)>, DbError> {
        let rows = sqlx::query(
            r#"
            UPDATE outcome_decisions
            SET status = 'expired'
            WHERE status IN ('open', 'presented')
              AND expires_at IS NOT NULL
              AND expires_at <= now()
            RETURNING id, outcome_id, work_item_id, contract_revision_id, reason_code
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get("id")?,
                    r.try_get("outcome_id")?,
                    r.try_get("work_item_id")?,
                    r.try_get("contract_revision_id")?,
                    r.try_get("reason_code")?,
                ))
            })
            .collect()
    }
}

pub async fn list_decisions_for_outcome(
    pool: &PgPool,
    outcome_id: Uuid,
) -> Result<Vec<OutcomeDecision>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, outcome_id, contract_revision_id, run_id, work_item_id, idempotency_key,
               status, reason_code, completed_summary, problem_summary, next_step_summary,
               recommendation, options, resolution, resolved_by, resolved_at, expires_at, created_at
        FROM outcome_decisions
        WHERE outcome_id = $1
        ORDER BY created_at ASC, id ASC
        "#,
    )
    .bind(outcome_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_decision).collect()
}

fn row_to_decision(r: &sqlx::postgres::PgRow) -> Result<OutcomeDecision, DbError> {
    Ok(OutcomeDecision {
        id: r.try_get("id")?,
        outcome_id: r.try_get("outcome_id")?,
        contract_revision_id: r.try_get("contract_revision_id")?,
        run_id: r.try_get("run_id")?,
        work_item_id: r.try_get("work_item_id")?,
        idempotency_key: r.try_get("idempotency_key")?,
        status: r.try_get::<String, _>("status")?.parse()?,
        reason_code: r.try_get("reason_code")?,
        completed_summary: r.try_get("completed_summary")?,
        problem_summary: r.try_get("problem_summary")?,
        next_step_summary: r.try_get("next_step_summary")?,
        recommendation: r.try_get("recommendation")?,
        options: r.try_get("options")?,
        resolution: r.try_get("resolution")?,
        resolved_by: r.try_get("resolved_by")?,
        resolved_at: r.try_get("resolved_at")?,
        expires_at: r.try_get("expires_at")?,
        created_at: r.try_get("created_at")?,
    })
}
