//! Domain 4 repository: runs, bot_run_leases ((bot_id, scope) parallel leases), retired_agents.

use botseat_core::models::{BotRunLease, RetiredAgent, Run};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::error::DbError;

/// Authoritative server-side run & subagent context fetched from PG17 for internal tool authorization.
#[derive(Debug, Clone)]
pub struct AuthoritativeRunContext {
    pub run_id: Uuid,
    pub bot_id: Uuid,
    pub origin: String,
    pub channel_id: Option<Uuid>,
    pub status: String,
    pub is_subagent: bool,
    pub subagent_type: Option<String>,
    pub result_summary: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct RuntimeRepo {
    pool: PgPool,
}

impl RuntimeRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn insert_run(&self, run: &Run) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO runs (
                id, bot_id, context_session_id, user_message_id, channel_id, delivery_id,
                group_task_id, outcome_id, outcome_work_item_id, outcome_thread_id,
                origin, status, runtime_turn_id, runtime_engine, runtime_adapter_id,
                ownership_epoch, target_computer_id, required_isolation_rank, desktop_required,
                working_directory, external_side_effect_state, pause_reason_code,
                request_progress, request_next_check_at, memory_review_pending,
                background_work_pending, inference_provider, inference_model, inference_fallback,
                result_summary, error, started_at, completed_at, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6,
                $7, $8, $9, $10,
                $11, $12, $13, $14, $15,
                $16, $17, $18, $19,
                $20, $21, $22,
                $23, $24, $25,
                $26, $27, $28, $29,
                $30, $31, $32, $33, $34, $35
            )
            "#,
        )
        .bind(run.id)
        .bind(run.bot_id)
        .bind(run.context_session_id)
        .bind(run.user_message_id)
        .bind(run.channel_id)
        .bind(run.delivery_id)
        .bind(run.group_task_id)
        .bind(run.outcome_id)
        .bind(run.outcome_work_item_id)
        .bind(run.outcome_thread_id)
        .bind(&run.origin)
        .bind(run.status.as_str())
        .bind(&run.runtime_turn_id)
        .bind(&run.runtime_engine)
        .bind(&run.runtime_adapter_id)
        .bind(run.ownership_epoch)
        .bind(run.target_computer_id)
        .bind(run.required_isolation_rank)
        .bind(run.desktop_required)
        .bind(&run.working_directory)
        .bind(run.external_side_effect_state.as_str())
        .bind(&run.pause_reason_code)
        .bind(&run.request_progress)
        .bind(run.request_next_check_at)
        .bind(run.memory_review_pending)
        .bind(run.background_work_pending)
        .bind(&run.inference_provider)
        .bind(&run.inference_model)
        .bind(&run.inference_fallback)
        .bind(&run.result_summary)
        .bind(&run.error)
        .bind(run.started_at)
        .bind(run.completed_at)
        .bind(run.created_at)
        .bind(run.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Acquire or take over an expired `(bot_id, scope)` run lease.
    /// Allows the same bot to legally run parallel work across distinct scopes
    /// (e.g. `foreground`, `outcome:<id>`, `outcome-thread:<id>`, `automation:<id>`).
    pub async fn acquire_bot_lease(
        &self,
        bot_id: Uuid,
        scope: &str,
        run_id: Uuid,
        owner_worker_id: &str,
        lease_secs: i64,
    ) -> Result<Option<BotRunLease>, DbError> {
        let lease_token = botseat_core::new_uuid_v7();
        let secs = lease_secs.max(1) as f64;

        let row = sqlx::query(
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
            RETURNING bot_id, scope, run_id, lease_token, owner_worker_id, expires_at, updated_at
            "#,
        )
        .bind(bot_id)
        .bind(scope)
        .bind(run_id)
        .bind(lease_token)
        .bind(owner_worker_id)
        .bind(secs)
        .fetch_optional(&self.pool)
        .await?;

        row.map(|r| -> Result<BotRunLease, DbError> {
            Ok(BotRunLease {
                bot_id: r.try_get("bot_id")?,
                scope: r.try_get("scope")?,
                run_id: r.try_get("run_id")?,
                lease_token: r.try_get("lease_token")?,
                owner_worker_id: r.try_get("owner_worker_id")?,
                expires_at: r.try_get::<DateTime<Utc>, _>("expires_at")?,
                updated_at: r.try_get("updated_at")?,
            })
        })
        .transpose()
    }

    pub async fn release_bot_lease(
        &self,
        bot_id: Uuid,
        scope: &str,
        lease_token: Uuid,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            "DELETE FROM bot_run_leases WHERE bot_id = $1 AND scope = $2 AND lease_token = $3",
        )
        .bind(bot_id)
        .bind(scope)
        .bind(lease_token)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Extend an active `(bot_id, scope)` lease ONLY if `lease_token` still matches.
    pub async fn renew_bot_lease(
        &self,
        bot_id: Uuid,
        scope: &str,
        lease_token: Uuid,
        extend_secs: i64,
    ) -> Result<bool, DbError> {
        let secs = extend_secs.max(10) as f64;
        let res = sqlx::query(
            r#"
            UPDATE bot_run_leases
            SET expires_at = now() + make_interval(secs => $4),
                updated_at = now()
            WHERE bot_id = $1 AND scope = $2 AND lease_token = $3
            "#,
        )
        .bind(bot_id)
        .bind(scope)
        .bind(lease_token)
        .bind(secs)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Transition a `runs` row to a new status (`running`, `completed`, `failed`, `cancelled`, `interrupted`).
    pub async fn update_run_status(
        &self,
        run_id: Uuid,
        status: &str,
        result_summary: Option<Value>,
        error: Option<&str>,
    ) -> Result<bool, DbError> {
        let res = sqlx::query(
            r#"
            UPDATE runs
            SET status = $2,
                started_at = CASE WHEN $2 = 'running' THEN COALESCE(started_at, now()) ELSE started_at END,
                completed_at = CASE WHEN $2 IN ('completed', 'failed', 'cancelled', 'interrupted') THEN COALESCE(completed_at, now()) ELSE completed_at END,
                result_summary = COALESCE($3, result_summary),
                error = COALESCE($4, error),
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(run_id)
        .bind(status)
        .bind(result_summary)
        .bind(error)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Fetch authoritative run + subagent context from PostgreSQL for internal tool gateway checks.
    pub async fn get_authoritative_run_context(
        &self,
        run_id: Uuid,
    ) -> Result<Option<AuthoritativeRunContext>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT r.id, r.bot_id, r.origin, r.channel_id, r.status, r.result_summary,
                   s.id AS subagent_id, s.subagent_type
            FROM runs r
            LEFT JOIN subagents s ON s.current_run_id = r.id
            WHERE r.id = $1
            LIMIT 1
            "#,
        )
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(r) = row else {
            return Ok(None);
        };
        let subagent_id: Option<Uuid> = r.try_get("subagent_id")?;
        let origin: String = r.try_get("origin")?;
        Ok(Some(AuthoritativeRunContext {
            run_id: r.try_get("id")?,
            bot_id: r.try_get("bot_id")?,
            is_subagent: subagent_id.is_some() || origin == "subagent",
            origin,
            channel_id: r.try_get("channel_id")?,
            status: r.try_get("status")?,
            subagent_type: r.try_get("subagent_type")?,
            result_summary: r.try_get("result_summary")?,
        }))
    }

    pub async fn list_bot_leases(&self, bot_id: Uuid) -> Result<Vec<BotRunLease>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT bot_id, scope, run_id, lease_token, owner_worker_id, expires_at, updated_at
            FROM bot_run_leases
            WHERE bot_id = $1
            ORDER BY scope ASC
            "#,
        )
        .bind(bot_id)
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|r| -> Result<BotRunLease, DbError> {
                Ok(BotRunLease {
                    bot_id: r.try_get("bot_id")?,
                    scope: r.try_get("scope")?,
                    run_id: r.try_get("run_id")?,
                    lease_token: r.try_get("lease_token")?,
                    owner_worker_id: r.try_get("owner_worker_id")?,
                    expires_at: r.try_get("expires_at")?,
                    updated_at: r.try_get("updated_at")?,
                })
            })
            .collect()
    }

    pub async fn upsert_retired_agent(&self, retired: &RetiredAgent) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO retired_agents (
                bot_id, enterprise_id, source_owner_user_id, target_epoch, cleanup_status,
                pending_cleanup, next_retry_at, last_error, retired_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            ON CONFLICT (bot_id) DO UPDATE SET
                target_epoch = GREATEST(retired_agents.target_epoch, EXCLUDED.target_epoch),
                cleanup_status = EXCLUDED.cleanup_status,
                pending_cleanup = EXCLUDED.pending_cleanup,
                next_retry_at = EXCLUDED.next_retry_at,
                last_error = EXCLUDED.last_error,
                updated_at = EXCLUDED.updated_at
            "#,
        )
        .bind(retired.bot_id)
        .bind(&retired.enterprise_id)
        .bind(&retired.source_owner_user_id)
        .bind(retired.target_epoch)
        .bind(&retired.cleanup_status)
        .bind(&retired.pending_cleanup)
        .bind(retired.next_retry_at)
        .bind(&retired.last_error)
        .bind(retired.retired_at)
        .bind(retired.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
