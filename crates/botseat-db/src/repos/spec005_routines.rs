//! Spec 005 Routines, Revisions, Deduplicated Executions, Automation Webhooks,
//! and `automation_results` repository (`FP-036`).

use botseat_core::enums::{
    ApprovalKind, ApprovalStatus, JobQueueName, RoutineExecutionKind, RoutineScheduleKind,
};
use botseat_core::error::CoreError;
use botseat_core::event_topics;
use botseat_core::ids::{new_uuid_v7, sha256_hex};
use botseat_core::models::{
    ApprovalRequest, AutomationWebhook, EnqueueJob, NewEvent, Routine, RoutineExecution,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::crypto::{decrypt_secret, encrypt_secret};
use crate::error::DbError;
use crate::events::EventLogRepo;
use crate::queue::JobQueueRepo;

#[derive(Debug, Clone)]
pub struct RoutineTimezoneRecalcUpdate {
    pub routine_id: Uuid,
    pub bot_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub next_run_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct Spec005RoutineRepo {
    pool: PgPool,
}

#[derive(Debug, Clone)]
pub struct CreateRoutineInput {
    pub bot_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub executor_bot_id: Option<Uuid>,
    pub slug: String,
    pub name: String,
    pub prompt: String,
    pub schedule_kind: RoutineScheduleKind,
    pub cron_expression: Option<String>,
    pub interval_seconds: Option<i32>,
    pub timezone_mode: String,
    pub timezone: Option<String>,
    pub trigger_config: Value,
    pub enabled: bool,
    pub next_run_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdateRoutineInput {
    pub expected_revision: Option<i32>,
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub schedule_kind: Option<RoutineScheduleKind>,
    pub cron_expression: Option<Option<String>>,
    pub interval_seconds: Option<Option<i32>>,
    pub timezone_mode: Option<String>,
    pub timezone: Option<Option<String>>,
    pub trigger_config: Option<Value>,
    pub enabled: Option<bool>,
    pub next_run_at: Option<Option<DateTime<Utc>>>,
}

impl Spec005RoutineRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn create_routine(&self, input: &CreateRoutineInput) -> Result<Routine, DbError> {
        let mut tx = self.pool.begin().await?;
        let id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO routines (
                id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                required_isolation_rank, target_computer_id, desktop_required, enabled,
                current_revision, next_run_at, created_at, updated_at
            )
            VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8,
                $9, $10, $11, $12, $13,
                0, NULL, false, $14,
                1, $15, now(), now()
            )
            RETURNING id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                      cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                      required_isolation_rank, target_computer_id, desktop_required, enabled,
                      current_revision, next_run_at, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(input.bot_id)
        .bind(input.channel_id)
        .bind(input.executor_bot_id)
        .bind(&input.slug)
        .bind(&input.name)
        .bind(&input.prompt)
        .bind(input.schedule_kind.as_str())
        .bind(&input.cron_expression)
        .bind(input.interval_seconds)
        .bind(&input.timezone_mode)
        .bind(&input.timezone)
        .bind(&input.trigger_config)
        .bind(input.enabled)
        .bind(input.next_run_at)
        .fetch_one(&mut *tx)
        .await?;
        let routine = row_to_routine(&row)?;

        sqlx::query(
            r#"
            INSERT INTO routine_revisions (id, routine_id, revision, snapshot, created_at)
            VALUES ($1, $2, 1, $3, now())
            "#,
        )
        .bind(new_uuid_v7())
        .bind(id)
        .bind(serde_json::to_value(&routine).unwrap_or_else(|_| json!({})))
        .execute(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::ROUTINE_CREATED.to_owned(),
                entity_id: Some(id.to_string()),
                payload: json!({
                    "routineId": id,
                    "botId": routine.bot_id,
                    "channelId": routine.channel_id,
                    "scheduleKind": routine.schedule_kind.as_str(),
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(routine)
    }

    pub async fn get_routine(&self, routine_id: Uuid) -> Result<Option<Routine>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                   cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                   required_isolation_rank, target_computer_id, desktop_required, enabled,
                   current_revision, next_run_at, created_at, updated_at
            FROM routines WHERE id = $1
            "#,
        )
        .bind(routine_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_routine).transpose()
    }

    pub async fn list_bot_routines(&self, bot_id: Uuid) -> Result<Vec<Routine>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                   cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                   required_isolation_rank, target_computer_id, desktop_required, enabled,
                   current_revision, next_run_at, created_at, updated_at
            FROM routines
            WHERE bot_id = $1
            ORDER BY created_at DESC
            "#,
        )
        .bind(bot_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_routine).collect()
    }

    pub async fn find_bot_routines_by_slug(
        &self,
        bot_id: Uuid,
        slug: &str,
    ) -> Result<Vec<Routine>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                   cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                   required_isolation_rank, target_computer_id, desktop_required, enabled,
                   current_revision, next_run_at, created_at, updated_at
            FROM routines
            WHERE bot_id = $1 AND slug = $2
            ORDER BY created_at DESC
            "#,
        )
        .bind(bot_id)
        .bind(slug)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_routine).collect()
    }

    pub async fn list_channel_routines(&self, channel_id: Uuid) -> Result<Vec<Routine>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                   cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                   required_isolation_rank, target_computer_id, desktop_required, enabled,
                   current_revision, next_run_at, created_at, updated_at
            FROM routines
            WHERE channel_id = $1
            ORDER BY created_at DESC
            "#,
        )
        .bind(channel_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_routine).collect()
    }

    /// List all cron routines configured to follow the user's global timezone (`timezone_mode IN ('user', 'owner_tz')`).
    pub async fn list_user_tz_cron_routines(&self, user_id: &str) -> Result<Vec<Routine>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                   cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                   required_isolation_rank, target_computer_id, desktop_required, enabled,
                   current_revision, next_run_at, created_at, updated_at
            FROM routines
            WHERE schedule_kind = 'cron'
              AND timezone_mode IN ('user', 'owner_tz')
              AND id IN (SELECT id FROM routine_owners WHERE owner_user_id = $1)
            ORDER BY created_at ASC
            "#,
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_routine).collect()
    }

    /// Atomically apply recalculated `timezone` and `next_run_at` to user-timezone cron routines
    /// and emit commit-ordered `routine.updated` events so all online clients refresh immediately.
    pub async fn apply_user_timezone_recalculation(
        &self,
        new_timezone: &str,
        updates: &[RoutineTimezoneRecalcUpdate],
    ) -> Result<usize, DbError> {
        if updates.is_empty() {
            return Ok(0);
        }
        let mut tx = self.pool.begin().await?;
        let mut count = 0usize;
        for upd in updates {
            let affected = sqlx::query(
                r#"
                UPDATE routines
                SET timezone = $2,
                    next_run_at = $3,
                    updated_at = now()
                WHERE id = $1
                  AND schedule_kind = 'cron'
                  AND timezone_mode IN ('user', 'owner_tz')
                "#,
            )
            .bind(upd.routine_id)
            .bind(new_timezone)
            .bind(upd.next_run_at)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if affected > 0 {
                count += 1;
                EventLogRepo::append_in_tx(
                    &mut tx,
                    &NewEvent {
                        topic: event_topics::ROUTINE_UPDATED.to_owned(),
                        entity_id: Some(upd.routine_id.to_string()),
                        payload: json!({
                            "routineId": upd.routine_id,
                            "botId": upd.bot_id,
                            "channelId": upd.channel_id,
                            "reason": "user_time_zone_changed",
                            "timezone": new_timezone,
                            "nextRunAt": upd.next_run_at,
                        }),
                    },
                )
                .await?;
            }
        }
        tx.commit().await?;
        Ok(count)
    }

    pub async fn update_routine(
        &self,
        routine_id: Uuid,
        patch: &UpdateRoutineInput,
    ) -> Result<Option<Routine>, DbError> {
        let mut tx = self.pool.begin().await?;
        let existing_row = sqlx::query(
            r#"
            SELECT id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                   cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                   required_isolation_rank, target_computer_id, desktop_required, enabled,
                   current_revision, next_run_at, created_at, updated_at
            FROM routines WHERE id = $1 FOR UPDATE
            "#,
        )
        .bind(routine_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(ex) = existing_row else {
            return Ok(None);
        };
        let cur = row_to_routine(&ex)?;
        if let Some(exp) = patch.expected_revision
            && exp != cur.current_revision
        {
            return Err(DbError::Core(CoreError::conflict(
                "routine_revision_conflict",
                format!(
                    "Expected routine revision {exp} does not match current revision {}",
                    cur.current_revision
                ),
            )));
        }

        let next_rev = cur.current_revision + 1;
        let name = patch.name.clone().unwrap_or(cur.name);
        let prompt = patch.prompt.clone().unwrap_or(cur.prompt);
        let schedule_kind = patch.schedule_kind.unwrap_or(cur.schedule_kind);
        let cron_expression = patch.cron_expression.clone().unwrap_or(cur.cron_expression);
        let interval_seconds = patch.interval_seconds.unwrap_or(cur.interval_seconds);
        let timezone_mode = patch.timezone_mode.clone().unwrap_or(cur.timezone_mode);
        let timezone = patch.timezone.clone().unwrap_or(cur.timezone);
        let trigger_config = patch.trigger_config.clone().unwrap_or(cur.trigger_config);
        let enabled = patch.enabled.unwrap_or(cur.enabled);
        let next_run_at = patch.next_run_at.unwrap_or(cur.next_run_at);

        let updated_row = sqlx::query(
            r#"
            UPDATE routines
            SET name = $2,
                prompt = $3,
                schedule_kind = $4,
                cron_expression = $5,
                interval_seconds = $6,
                timezone_mode = $7,
                timezone = $8,
                trigger_config = $9,
                enabled = $10,
                current_revision = $11,
                next_run_at = $12,
                updated_at = now()
            WHERE id = $1
            RETURNING id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                      cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                      required_isolation_rank, target_computer_id, desktop_required, enabled,
                      current_revision, next_run_at, created_at, updated_at
            "#,
        )
        .bind(routine_id)
        .bind(&name)
        .bind(&prompt)
        .bind(schedule_kind.as_str())
        .bind(&cron_expression)
        .bind(interval_seconds)
        .bind(&timezone_mode)
        .bind(&timezone)
        .bind(&trigger_config)
        .bind(enabled)
        .bind(next_rev)
        .bind(next_run_at)
        .fetch_one(&mut *tx)
        .await?;
        let updated = row_to_routine(&updated_row)?;

        sqlx::query(
            "INSERT INTO routine_revisions (id, routine_id, revision, snapshot, created_at) VALUES ($1, $2, $3, $4, now())",
        )
        .bind(new_uuid_v7())
        .bind(routine_id)
        .bind(next_rev)
        .bind(serde_json::to_value(&updated).unwrap_or_else(|_| json!({})))
        .execute(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::ROUTINE_UPDATED.to_owned(),
                entity_id: Some(routine_id.to_string()),
                payload: json!({
                    "routineId": routine_id,
                    "botId": updated.bot_id,
                    "channelId": updated.channel_id,
                    "revision": next_rev,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        Ok(Some(updated))
    }

    pub async fn set_routine_enabled(
        &self,
        routine_id: Uuid,
        enabled: bool,
    ) -> Result<Option<Routine>, DbError> {
        self.set_routine_enabled_with_next_run(routine_id, enabled, None)
            .await
    }

    pub async fn set_routine_enabled_with_next_run(
        &self,
        routine_id: Uuid,
        enabled: bool,
        next_run_at: Option<Option<DateTime<Utc>>>,
    ) -> Result<Option<Routine>, DbError> {
        let mut tx = self.pool.begin().await?;
        let row = if let Some(next_run) = next_run_at {
            sqlx::query(
                r#"
                UPDATE routines SET enabled = $2, next_run_at = $3, updated_at = now()
                WHERE id = $1
                RETURNING id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                          cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                          required_isolation_rank, target_computer_id, desktop_required, enabled,
                          current_revision, next_run_at, created_at, updated_at
                "#,
            )
            .bind(routine_id)
            .bind(enabled)
            .bind(next_run)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            sqlx::query(
                r#"
                UPDATE routines SET enabled = $2, updated_at = now()
                WHERE id = $1
                RETURNING id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                          cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                          required_isolation_rank, target_computer_id, desktop_required, enabled,
                          current_revision, next_run_at, created_at, updated_at
                "#,
            )
            .bind(routine_id)
            .bind(enabled)
            .fetch_optional(&mut *tx)
            .await?
        };
        let Some(r) = row else {
            return Ok(None);
        };
        let routine = row_to_routine(&r)?;
        let topic = if enabled {
            event_topics::ROUTINE_RESUMED
        } else {
            event_topics::ROUTINE_PAUSED
        };
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: topic.to_owned(),
                entity_id: Some(routine_id.to_string()),
                payload: json!({
                    "routineId": routine_id,
                    "botId": routine.bot_id,
                    "channelId": routine.channel_id,
                    "enabled": enabled,
                }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(Some(routine))
    }

    pub async fn delete_routine(&self, routine_id: Uuid) -> Result<bool, DbError> {
        let mut tx = self.pool.begin().await?;
        let existing_meta = sqlx::query("SELECT bot_id, channel_id FROM routines WHERE id = $1")
            .bind(routine_id)
            .fetch_optional(&mut *tx)
            .await?;
        // Delete executions first because `routine_executions.routine_revision_id` is ON DELETE RESTRICT
        sqlx::query("DELETE FROM routine_executions WHERE routine_id = $1")
            .bind(routine_id)
            .execute(&mut *tx)
            .await?;
        let deleted = sqlx::query("DELETE FROM routines WHERE id = $1")
            .bind(routine_id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            == 1;
        if deleted {
            let bot_id: Option<Uuid> = existing_meta
                .as_ref()
                .and_then(|r| r.try_get("bot_id").ok().flatten());
            let channel_id: Option<Uuid> = existing_meta
                .as_ref()
                .and_then(|r| r.try_get("channel_id").ok().flatten());
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::ROUTINE_DELETED.to_owned(),
                    entity_id: Some(routine_id.to_string()),
                    payload: json!({
                        "routineId": routine_id,
                        "botId": bot_id,
                        "channelId": channel_id,
                    }),
                },
            )
            .await?;
        }
        tx.commit().await?;
        Ok(deleted)
    }

    /// Idempotently create a `routine_executions` record (enforced by unique `dedupe_key`)
    /// and enqueue a persistent `job_queue(queue_name='automation')` job.
    /// Returns `Ok(None)` if `dedupe_key` already existed (concurrent duplicate prevented!).
    pub async fn trigger_routine_execution(
        &self,
        routine_id: Uuid,
        kind: RoutineExecutionKind,
        dedupe_key: Option<&str>,
        scheduled_for: Option<DateTime<Utc>>,
        event_payload: Option<Value>,
    ) -> Result<Option<RoutineExecution>, DbError> {
        let mut tx = self.pool.begin().await?;
        let rev_id: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT rr.id
            FROM routine_revisions rr
            INNER JOIN routines r ON r.id = rr.routine_id AND r.current_revision = rr.revision
            WHERE r.id = $1
            LIMIT 1
            "#,
        )
        .bind(routine_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(routine_revision_id) = rev_id else {
            return Err(DbError::Core(CoreError::not_found(
                "routine_not_found",
                "Routine not found",
            )));
        };

        let exec_id = new_uuid_v7();
        let row = sqlx::query(
            r#"
            INSERT INTO routine_executions (
                id, routine_id, routine_revision_id, run_id, channel_message_id,
                kind, status, dedupe_key, scheduled_for, started_at, completed_at, error, created_at
            )
            VALUES ($1, $2, $3, NULL, NULL, $4, 'queued', $5, $6, NULL, NULL, NULL, now())
            ON CONFLICT (dedupe_key) DO NOTHING
            RETURNING id, routine_id, routine_revision_id, run_id, channel_message_id,
                      kind, status, dedupe_key, scheduled_for, started_at, completed_at, error, created_at
            "#,
        )
        .bind(exec_id)
        .bind(routine_id)
        .bind(routine_revision_id)
        .bind(kind.as_str())
        .bind(dedupe_key)
        .bind(scheduled_for)
        .fetch_optional(&mut *tx)
        .await?;

        let Some(r) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let exec = row_to_execution(&r)?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::ROUTINE_EXECUTION_QUEUED.to_owned(),
                entity_id: Some(routine_id.to_string()),
                payload: json!({
                    "routineId": routine_id,
                    "executionId": exec.id,
                    "kind": kind.as_str(),
                    "status": "queued",
                }),
            },
        )
        .await?;

        // Atomically enqueue automation job inside the same transaction (`P1-8`)
        let mut job = EnqueueJob::new(
            JobQueueName::Automation,
            json!({
                "kind": "routine_execution",
                "routineId": routine_id,
                "executionId": exec.id,
                "eventPayload": event_payload,
            }),
        );
        job.dedupe_key = dedupe_key.map(str::to_owned);
        let _ = JobQueueRepo::enqueue_in_tx(&mut tx, &job).await?;

        tx.commit().await?;
        Ok(Some(exec))
    }

    pub async fn list_executions(
        &self,
        routine_id: Uuid,
        limit: i64,
    ) -> Result<Vec<RoutineExecution>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, routine_id, routine_revision_id, run_id, channel_message_id,
                   kind, status, dedupe_key, scheduled_for, started_at, completed_at, error, created_at
            FROM routine_executions
            WHERE routine_id = $1
            ORDER BY created_at DESC
            LIMIT $2
            "#,
        )
        .bind(routine_id)
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_execution).collect()
    }

    pub async fn list_due_routines(&self) -> Result<Vec<Routine>, DbError> {
        // NOTE: Hidden sidebar channels do NOT disable their enabled routines (`Spec 005` §11.4),
        // but archived/frozen/transferred bots MUST be excluded (`P1-6`).
        let rows = sqlx::query(
            r#"
            SELECT r.id, r.bot_id, r.channel_id, r.executor_bot_id, r.slug, r.name, r.prompt, r.schedule_kind,
                   r.cron_expression, r.interval_seconds, r.timezone_mode, r.timezone, r.trigger_config,
                   r.required_isolation_rank, r.target_computer_id, r.desktop_required, r.enabled,
                   r.current_revision, r.next_run_at, r.created_at, r.updated_at
            FROM routines r
            LEFT JOIN bots b ON b.id = COALESCE(r.bot_id, r.executor_bot_id)
            WHERE r.enabled = true
              AND r.schedule_kind IN ('cron', 'interval')
              AND r.next_run_at IS NOT NULL
              AND r.next_run_at <= now()
              AND (b.id IS NULL OR (b.status = 'active' AND b.enterprise_lifecycle = 'active'))
            ORDER BY r.next_run_at ASC
            LIMIT 32
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_routine).collect()
    }

    pub async fn advance_routine_next_run(
        &self,
        routine_id: Uuid,
        next_run_at: Option<DateTime<Utc>>,
    ) -> Result<(), DbError> {
        sqlx::query("UPDATE routines SET next_run_at = $2, updated_at = now() WHERE id = $1")
            .bind(routine_id)
            .bind(next_run_at)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn update_execution_status(
        &self,
        execution_id: Uuid,
        status: &str,
        error: Option<&str>,
    ) -> Result<(), DbError> {
        self.update_execution_status_with_run(execution_id, status, None, error)
            .await
    }

    pub async fn update_execution_status_with_run(
        &self,
        execution_id: Uuid,
        status: &str,
        run_id: Option<Uuid>,
        error: Option<&str>,
    ) -> Result<(), DbError> {
        let mut tx = self.pool.begin().await?;
        let routine_id: Option<Uuid> = sqlx::query_scalar(
            r#"
            UPDATE routine_executions
            SET status = $2,
                run_id = COALESCE($4, run_id),
                started_at = CASE WHEN $2 = 'running' THEN COALESCE(started_at, now()) ELSE started_at END,
                completed_at = CASE WHEN $2 IN ('completed', 'failed', 'cancelled', 'skipped') THEN now() ELSE completed_at END,
                error = COALESCE($3, error)
            WHERE id = $1
            RETURNING routine_id
            "#,
        )
        .bind(execution_id)
        .bind(status)
        .bind(error)
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await?;

        if let Some(rid) = routine_id {
            let topic = match status {
                "completed" => Some(event_topics::ROUTINE_EXECUTION_COMPLETED),
                "failed" => Some(event_topics::ROUTINE_EXECUTION_FAILED),
                "cancelled" => Some(event_topics::ROUTINE_EXECUTION_CANCELLED),
                _ => None,
            };
            if let Some(t) = topic {
                EventLogRepo::append_in_tx(
                    &mut tx,
                    &NewEvent {
                        topic: t.to_owned(),
                        entity_id: Some(rid.to_string()),
                        payload: json!({
                            "routineId": rid,
                            "executionId": execution_id,
                            "status": status,
                        }),
                    },
                )
                .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    // ------------------------------------------------------------------------
    // Automation Webhooks (`55 automation_webhooks`) & `29 automation_results`
    // ------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub async fn create_webhook(
        &self,
        auth_secret: &[u8],
        owner_user_id: &str,
        source_kind: &str,
        name: &str,
        routine_id: Uuid,
        raw_bearer_or_secret: &str,
        callback_url: Option<&str>,
    ) -> Result<AutomationWebhook, DbError> {
        self.create_webhook_with_config(
            auth_secret,
            owner_user_id,
            source_kind,
            name,
            routine_id,
            raw_bearer_or_secret,
            callback_url,
            &json!({}),
            true,
            "connected",
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_webhook_with_config(
        &self,
        auth_secret: &[u8],
        owner_user_id: &str,
        source_kind: &str,
        name: &str,
        routine_id: Uuid,
        raw_bearer_or_secret: &str,
        callback_url: Option<&str>,
        configuration: &Value,
        enabled: bool,
        status: &str,
        status_message: Option<&str>,
    ) -> Result<AutomationWebhook, DbError> {
        let id = new_uuid_v7();
        let token_hash = sha256_hex(raw_bearer_or_secret.as_bytes());
        let secret_enc = encrypt_secret(auth_secret, raw_bearer_or_secret.as_bytes())?;

        let row = sqlx::query(
            r#"
            INSERT INTO automation_webhooks (
                id, owner_user_id, source_kind, name, routine_id, token_hash, secret_enc,
                callback_url, remote_webhook_id, configuration, status, status_message,
                enabled, last_triggered_at, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NULL, $9, $10, $11, $12, NULL, now(), now())
            RETURNING id, owner_user_id, source_kind, name, routine_id, token_hash, secret_enc,
                      callback_url, remote_webhook_id, configuration, status, status_message,
                      enabled, last_triggered_at, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(owner_user_id)
        .bind(source_kind)
        .bind(name)
        .bind(routine_id)
        .bind(&token_hash)
        .bind(&secret_enc)
        .bind(callback_url)
        .bind(configuration)
        .bind(status)
        .bind(status_message)
        .bind(enabled)
        .fetch_one(&self.pool)
        .await?;
        row_to_webhook(&row)
    }

    pub async fn list_webhooks(
        &self,
        owner_user_id: &str,
    ) -> Result<Vec<AutomationWebhook>, DbError> {
        let rows = sqlx::query(
            r#"
            SELECT id, owner_user_id, source_kind, name, routine_id, token_hash, secret_enc,
                   callback_url, remote_webhook_id, configuration, status, status_message,
                   enabled, last_triggered_at, created_at, updated_at
            FROM automation_webhooks
            WHERE owner_user_id = $1
            ORDER BY created_at DESC
            "#,
        )
        .bind(owner_user_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(row_to_webhook).collect()
    }

    pub async fn get_webhook(&self, id: Uuid) -> Result<Option<AutomationWebhook>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, source_kind, name, routine_id, token_hash, secret_enc,
                   callback_url, remote_webhook_id, configuration, status, status_message,
                   enabled, last_triggered_at, created_at, updated_at
            FROM automation_webhooks
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_webhook).transpose()
    }

    pub async fn get_webhook_for_routine(
        &self,
        routine_id: Uuid,
    ) -> Result<Option<AutomationWebhook>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT id, owner_user_id, source_kind, name, routine_id, token_hash, secret_enc,
                   callback_url, remote_webhook_id, configuration, status, status_message,
                   enabled, last_triggered_at, created_at, updated_at
            FROM automation_webhooks
            WHERE routine_id = $1
            ORDER BY CASE WHEN source_kind = 'generic' THEN 0 ELSE 1 END, created_at ASC
            LIMIT 1
            "#,
        )
        .bind(routine_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_webhook).transpose()
    }

    pub async fn rotate_webhook_secret(
        &self,
        auth_secret: &[u8],
        webhook_id: Uuid,
        new_raw_secret: &str,
    ) -> Result<Option<AutomationWebhook>, DbError> {
        let token_hash = sha256_hex(new_raw_secret.as_bytes());
        let secret_enc = encrypt_secret(auth_secret, new_raw_secret.as_bytes())?;
        let row = sqlx::query(
            r#"
            UPDATE automation_webhooks
            SET token_hash = $2,
                secret_enc = $3,
                updated_at = now()
            WHERE id = $1
            RETURNING id, owner_user_id, source_kind, name, routine_id, token_hash, secret_enc,
                      callback_url, remote_webhook_id, configuration, status, status_message,
                      enabled, last_triggered_at, created_at, updated_at
            "#,
        )
        .bind(webhook_id)
        .bind(&token_hash)
        .bind(&secret_enc)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_webhook).transpose()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_webhook(
        &self,
        auth_secret: &[u8],
        webhook_id: Uuid,
        owner_user_id: &str,
        name: Option<&str>,
        configuration: Option<&Value>,
        enabled: Option<bool>,
        status: Option<&str>,
        status_message: Option<Option<&str>>,
        new_raw_secret: Option<&str>,
    ) -> Result<Option<AutomationWebhook>, DbError> {
        let Some(existing) = self.get_webhook(webhook_id).await? else {
            return Ok(None);
        };
        if existing.owner_user_id != owner_user_id {
            return Ok(None);
        }
        let (token_hash, secret_enc) = if let Some(raw) = new_raw_secret {
            (
                sha256_hex(raw.as_bytes()),
                Some(encrypt_secret(auth_secret, raw.as_bytes())?),
            )
        } else {
            (existing.token_hash, existing.secret_enc)
        };
        let next_enabled = enabled.unwrap_or(existing.enabled);
        let next_status = status.map(str::to_owned).unwrap_or_else(|| {
            if next_enabled {
                "connected".to_owned()
            } else {
                "paused".to_owned()
            }
        });
        let next_status_message = match status_message {
            Some(opt) => opt.map(str::to_owned),
            None => existing.status_message,
        };
        let row = sqlx::query(
            r#"
            UPDATE automation_webhooks
            SET name = $3,
                configuration = $4,
                enabled = $5,
                status = $6,
                status_message = $7,
                token_hash = $8,
                secret_enc = $9,
                updated_at = now()
            WHERE id = $1 AND owner_user_id = $2
            RETURNING id, owner_user_id, source_kind, name, routine_id, token_hash, secret_enc,
                      callback_url, remote_webhook_id, configuration, status, status_message,
                      enabled, last_triggered_at, created_at, updated_at
            "#,
        )
        .bind(webhook_id)
        .bind(owner_user_id)
        .bind(name.unwrap_or(&existing.name))
        .bind(configuration.unwrap_or(&existing.configuration))
        .bind(next_enabled)
        .bind(&next_status)
        .bind(&next_status_message)
        .bind(&token_hash)
        .bind(&secret_enc)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_webhook).transpose()
    }

    pub async fn set_routine_generic_webhook_enabled(
        &self,
        routine_id: Uuid,
        enabled: bool,
    ) -> Result<u64, DbError> {
        let status = if enabled { "connected" } else { "paused" };
        let res = sqlx::query(
            r#"
            UPDATE automation_webhooks
            SET enabled = $2,
                status = $3,
                updated_at = now()
            WHERE routine_id = $1 AND source_kind = 'generic'
            "#,
        )
        .bind(routine_id)
        .bind(enabled)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    pub async fn delete_routine_generic_webhooks(&self, routine_id: Uuid) -> Result<u64, DbError> {
        let res = sqlx::query(
            "DELETE FROM automation_webhooks WHERE routine_id = $1 AND source_kind = 'generic'",
        )
        .bind(routine_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Atomically consume a single-use approved `routine_webhook_secret` approval request.
    /// Transitions `approved` -> `consumed` in a single statement so replay is impossible.
    pub async fn consume_routine_webhook_secret_approval(
        &self,
        approval_id: Uuid,
        owner_user_id: &str,
        bot_id: Uuid,
        routine_id: Uuid,
    ) -> Result<Option<ApprovalRequest>, DbError> {
        let row = sqlx::query(
            r#"
            UPDATE approval_requests
            SET status = 'consumed',
                consumed_at = now(),
                updated_at = now()
            WHERE id = $1
              AND kind = $2
              AND status = 'approved'
              AND owner_user_id = $3
              AND bot_id = $4
              AND (expires_at IS NULL OR expires_at > now())
              AND request_payload->>'routineId' = $5
            RETURNING id, kind, owner_user_id, bot_id, run_id, channel_id, message_id,
                      source_call_id, status, policy_version, read_lease_digest,
                      request_payload, decision_payload, expires_at, decided_at,
                      consumed_at, created_at, updated_at
            "#,
        )
        .bind(approval_id)
        .bind(ApprovalKind::RoutineWebhookSecret.as_str())
        .bind(owner_user_id)
        .bind(bot_id)
        .bind(routine_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(row_to_approval_request).transpose()
    }

    pub fn decrypt_webhook_secret(
        auth_secret: &[u8],
        webhook: &AutomationWebhook,
    ) -> Result<Option<String>, DbError> {
        let Some(enc) = webhook.secret_enc.as_deref() else {
            return Ok(None);
        };
        let bytes = decrypt_secret(auth_secret, enc)?;
        let s = String::from_utf8(bytes)
            .map_err(|e| DbError::Crypto(format!("Invalid UTF-8 webhook secret: {e}")))?;
        Ok(Some(s))
    }

    pub async fn touch_webhook_triggered(&self, webhook_id: Uuid) -> Result<(), DbError> {
        sqlx::query(
            "UPDATE automation_webhooks SET last_triggered_at = now(), updated_at = now() WHERE id = $1",
        )
        .bind(webhook_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn delete_webhook(
        &self,
        webhook_id: Uuid,
        owner_user_id: &str,
    ) -> Result<bool, DbError> {
        let affected =
            sqlx::query("DELETE FROM automation_webhooks WHERE id = $1 AND owner_user_id = $2")
                .bind(webhook_id)
                .bind(owner_user_id)
                .execute(&self.pool)
                .await?
                .rows_affected();
        Ok(affected == 1)
    }

    pub async fn record_automation_result(
        &self,
        run_id: Uuid,
        message: &str,
        wake_run_id: Option<Uuid>,
    ) -> Result<(), DbError> {
        sqlx::query(
            r#"
            INSERT INTO automation_results (run_id, message, wake_run_id, created_at)
            VALUES ($1, $2, $3, now())
            ON CONFLICT (run_id) DO UPDATE SET
                message = EXCLUDED.message,
                wake_run_id = COALESCE(EXCLUDED.wake_run_id, automation_results.wake_run_id)
            "#,
        )
        .bind(run_id)
        .bind(message)
        .bind(wake_run_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn row_to_routine(r: &sqlx::postgres::PgRow) -> Result<Routine, DbError> {
    let schedule_kind: RoutineScheduleKind = r.try_get::<String, _>("schedule_kind")?.parse()?;
    Ok(Routine {
        id: r.try_get("id")?,
        bot_id: r.try_get("bot_id")?,
        channel_id: r.try_get("channel_id")?,
        executor_bot_id: r.try_get("executor_bot_id")?,
        slug: r.try_get("slug")?,
        name: r.try_get("name")?,
        prompt: r.try_get("prompt")?,
        schedule_kind,
        cron_expression: r.try_get("cron_expression")?,
        interval_seconds: r.try_get("interval_seconds")?,
        timezone_mode: r.try_get("timezone_mode")?,
        timezone: r.try_get("timezone")?,
        trigger_config: r.try_get("trigger_config")?,
        required_isolation_rank: r.try_get("required_isolation_rank")?,
        target_computer_id: r.try_get("target_computer_id")?,
        desktop_required: r.try_get("desktop_required")?,
        enabled: r.try_get("enabled")?,
        current_revision: r.try_get("current_revision")?,
        next_run_at: r.try_get("next_run_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_execution(r: &sqlx::postgres::PgRow) -> Result<RoutineExecution, DbError> {
    let kind: RoutineExecutionKind = r.try_get::<String, _>("kind")?.parse()?;
    Ok(RoutineExecution {
        id: r.try_get("id")?,
        routine_id: r.try_get("routine_id")?,
        routine_revision_id: r.try_get("routine_revision_id")?,
        run_id: r.try_get("run_id")?,
        channel_message_id: r.try_get("channel_message_id")?,
        kind,
        status: r.try_get("status")?,
        dedupe_key: r.try_get("dedupe_key")?,
        scheduled_for: r.try_get("scheduled_for")?,
        started_at: r.try_get("started_at")?,
        completed_at: r.try_get("completed_at")?,
        error: r.try_get("error")?,
        created_at: r.try_get("created_at")?,
    })
}

fn row_to_webhook(r: &sqlx::postgres::PgRow) -> Result<AutomationWebhook, DbError> {
    Ok(AutomationWebhook {
        id: r.try_get("id")?,
        owner_user_id: r.try_get("owner_user_id")?,
        source_kind: r.try_get("source_kind")?,
        name: r.try_get("name")?,
        routine_id: r.try_get("routine_id")?,
        token_hash: r.try_get("token_hash")?,
        secret_enc: r.try_get("secret_enc")?,
        callback_url: r.try_get("callback_url")?,
        remote_webhook_id: r.try_get("remote_webhook_id")?,
        configuration: r.try_get("configuration").unwrap_or_else(|_| json!({})),
        status: r
            .try_get("status")
            .unwrap_or_else(|_| "connected".to_owned()),
        status_message: r.try_get("status_message").unwrap_or(None),
        enabled: r.try_get("enabled")?,
        last_triggered_at: r.try_get("last_triggered_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}

fn row_to_approval_request(r: &sqlx::postgres::PgRow) -> Result<ApprovalRequest, DbError> {
    let kind: ApprovalKind = r.try_get::<String, _>("kind")?.parse()?;
    let status: ApprovalStatus = r.try_get::<String, _>("status")?.parse()?;
    Ok(ApprovalRequest {
        id: r.try_get("id")?,
        kind,
        owner_user_id: r.try_get("owner_user_id")?,
        bot_id: r.try_get("bot_id")?,
        run_id: r.try_get("run_id")?,
        channel_id: r.try_get("channel_id")?,
        message_id: r.try_get("message_id")?,
        source_call_id: r.try_get("source_call_id")?,
        status,
        policy_version: r.try_get("policy_version")?,
        read_lease_digest: r.try_get("read_lease_digest")?,
        request_payload: r.try_get("request_payload")?,
        decision_payload: r.try_get("decision_payload")?,
        expires_at: r.try_get("expires_at")?,
        decided_at: r.try_get("decided_at")?,
        consumed_at: r.try_get("consumed_at")?,
        created_at: r.try_get("created_at")?,
        updated_at: r.try_get("updated_at")?,
    })
}
