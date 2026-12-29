//! Timezone-aware Routine scheduler (`cron`/`interval`) with `dedupe_key` idempotency
//! and `automation` queue consumer wired to `BotRunExecutor` (`FP-036`, `P0-1`, `P1-6`).

use std::sync::Arc;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::enums::{RoutineExecutionKind, RoutineScheduleKind};
use botseat_core::group::BotLeaseScope;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::JobRecord;
use botseat_core::routine::{CronSchedule, compute_next_cron_naive};
use botseat_db::{DbError, RuntimeRepo, Spec005BotRepo, Spec005CalendarRepo, Spec005RoutineRepo};
use chrono::{Duration, Utc};
use serde_json::Value;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tracing::error;
use uuid::Uuid;

use crate::runtime::JobHandler;
use crate::spec005::executor::{
    BotRunExecutor, RoutineTurnRequest, build_running_run, spawn_lease_heartbeat,
};

const AUTOMATION_LEASE_SECS: i64 = 120;
const AUTOMATION_HEARTBEAT_INTERVAL: StdDuration = StdDuration::from_secs(20);

/// Scan due `cron` and `interval` routines (including those on hidden sidebar channels, excluding
/// archived/frozen bots), trigger deduplicated `routine_executions` (`dedupe_key = routine:<id>:<ts>`),
/// and advance `next_run_at`. If cron/timezone resolution fails, logs a structured error and
/// PRESERVES the existing `next_run_at` instead of writing `NULL` (`P1-6`).
pub async fn dispatch_due_routines(pool: &PgPool) -> Result<usize, DbError> {
    let r_repo = Spec005RoutineRepo::new(pool.clone());
    let cal_repo = Spec005CalendarRepo::new(pool.clone());
    let due = r_repo.list_due_routines().await?;

    let mut triggered = 0usize;
    for routine in due {
        let scheduled_for = routine.next_run_at.unwrap_or_else(Utc::now);
        let dedupe_key = format!("routine:{}:{}", routine.id, scheduled_for.timestamp());

        if r_repo
            .trigger_routine_execution(
                routine.id,
                RoutineExecutionKind::Scheduled,
                Some(&dedupe_key),
                Some(scheduled_for),
                None,
            )
            .await?
            .is_some()
        {
            triggered += 1;
        }

        // Compute next_run_at; NEVER overwrite with NULL on cron/tz parse errors!
        match routine.schedule_kind {
            RoutineScheduleKind::Interval => {
                let secs = routine.interval_seconds.unwrap_or(300).max(300);
                let next_run = Utc::now() + Duration::seconds(i64::from(secs));
                r_repo
                    .advance_routine_next_run(routine.id, Some(next_run))
                    .await?;
            }
            RoutineScheduleKind::Cron => {
                let owner = sqlx::query_scalar::<_, String>(
                    "SELECT owner_user_id FROM routine_owners WHERE id = $1",
                )
                .bind(routine.id)
                .fetch_one(pool)
                .await?;
                let owner_tz = cal_repo.effective_owner_time_zone(&owner).await?;
                let tz = if routine.timezone_mode == "fixed" {
                    routine.timezone.as_deref().unwrap_or(&owner_tz)
                } else {
                    &owner_tz
                };
                let mut exprs: Vec<String> = routine
                    .trigger_config
                    .get("schedules")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                if exprs.is_empty()
                    && let Some(ref single) = routine.cron_expression
                {
                    exprs.push(single.clone());
                }
                let mut parsed = Vec::with_capacity(exprs.len());
                let mut parse_failed = false;
                for e in &exprs {
                    match CronSchedule::parse(e) {
                        Ok(sched) => parsed.push(sched),
                        Err(err) => {
                            error!(
                                routine_id = %routine.id,
                                cron_expression = %e,
                                error = %err,
                                "Failed to parse routine cron expression; preserving existing next_run_at"
                            );
                            parse_failed = true;
                        }
                    }
                }
                if parse_failed || parsed.is_empty() {
                    continue;
                }
                match cal_repo.utc_to_local_naive(Utc::now(), tz).await {
                    Ok(now_local) => {
                        if let Some(next_local) = compute_next_cron_naive(&parsed, now_local) {
                            match cal_repo.local_naive_to_utc(next_local, tz).await {
                                Ok(next_utc) => {
                                    r_repo
                                        .advance_routine_next_run(routine.id, Some(next_utc))
                                        .await?;
                                }
                                Err(err) => {
                                    error!(
                                        routine_id = %routine.id,
                                        timezone = %tz,
                                        error = %err,
                                        "Failed to convert next cron fire to UTC; preserving existing next_run_at"
                                    );
                                }
                            }
                        } else {
                            error!(
                                routine_id = %routine.id,
                                timezone = %tz,
                                "No upcoming cron trigger found within 4 years; preserving existing next_run_at"
                            );
                        }
                    }
                    Err(err) => {
                        error!(
                            routine_id = %routine.id,
                            timezone = %tz,
                            error = %err,
                            "Failed to evaluate routine timezone; preserving existing next_run_at"
                        );
                    }
                }
            }
            RoutineScheduleKind::Event => {}
        }
    }

    Ok(triggered)
}

pub struct AutomationQueueHandler {
    pool: PgPool,
    executor: Option<Arc<dyn BotRunExecutor>>,
}

impl AutomationQueueHandler {
    pub fn new(pool: PgPool, executor: Option<Arc<dyn BotRunExecutor>>) -> Self {
        Self { pool, executor }
    }
}

#[async_trait]
impl JobHandler for AutomationQueueHandler {
    async fn handle(&self, job: &JobRecord) -> Result<(), DbError> {
        let kind = job
            .payload
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if kind != "routine_execution" && kind != "plugin_event_routine" {
            return Ok(());
        }
        let Some(routine_id) = job
            .payload
            .get("routineId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let persisted_execution_id = job
            .payload
            .get("executionId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        if kind == "routine_execution" && persisted_execution_id.is_none() {
            return Ok(());
        }
        let execution_id = persisted_execution_id.unwrap_or_else(new_uuid_v7);

        // Honest deferral when no BotRunExecutor is configured yet (`P0-1`):
        // leave `routine_executions.status = 'queued'` and return retryable `unavailable`.
        let Some(executor) = self.executor.as_ref() else {
            return Err(DbError::Core(CoreError::unavailable(
                "bot_run_executor_unconfigured",
                "BotRunExecutor is not configured yet; deferring routine execution cleanly",
            )));
        };

        let r_repo = Spec005RoutineRepo::new(self.pool.clone());
        let runtime_repo = RuntimeRepo::new(self.pool.clone());
        let bot_repo = Spec005BotRepo::new(self.pool.clone());

        let Some(routine) = r_repo.get_routine(routine_id).await? else {
            return Ok(());
        };

        // Acquire `automation:<routineId>` scope lease (legally parallel with `foreground`!)
        let scope = BotLeaseScope::Automation(routine_id).as_scope_key();
        let run_id = new_uuid_v7();
        let mut bot_id = routine.bot_id.or(routine.executor_bot_id);
        if bot_id.is_none()
            && let Some(cid) = routine.channel_id
        {
            bot_id = sqlx::query_scalar::<_, Uuid>(
                "SELECT bot_id FROM channel_members WHERE channel_id = $1 ORDER BY ordinal ASC LIMIT 1",
            )
            .bind(cid)
            .fetch_optional(&self.pool)
            .await?;
        }
        let lease = if let Some(bid) = bot_id {
            let Some(l) = runtime_repo
                .acquire_bot_lease(
                    bid,
                    &scope,
                    run_id,
                    "automation-worker",
                    AUTOMATION_LEASE_SECS,
                )
                .await?
            else {
                return Err(DbError::Core(CoreError::unavailable(
                    "routine_automation_busy",
                    format!("Routine {routine_id} automation lease is currently held"),
                )));
            };
            Some(l)
        } else {
            None
        };

        let created_run_id = if let Some(bid) = bot_id {
            let ownership_epoch = bot_repo
                .get_bot(bid)
                .await?
                .map(|b| b.ownership_epoch)
                .unwrap_or(1);
            let run = build_running_run(
                run_id,
                bid,
                ownership_epoch,
                "routine",
                routine.channel_id,
                None,
                None,
            );
            if let Err(err) = runtime_repo.insert_run(&run).await {
                if let Some(l) = lease {
                    let _ = runtime_repo
                        .release_bot_lease(l.bot_id, &scope, l.lease_token)
                        .await;
                }
                return Err(err);
            }
            Some(run_id)
        } else {
            None
        };

        if let Some(exec_id) = persisted_execution_id {
            r_repo
                .update_execution_status_with_run(exec_id, "running", created_run_id, None)
                .await?;
        }

        let hb_stop = CancellationToken::new();
        let hb_task = lease.as_ref().map(|l| {
            spawn_lease_heartbeat(
                self.pool.clone(),
                l.bot_id,
                scope.clone(),
                l.lease_token,
                AUTOMATION_LEASE_SECS,
                AUTOMATION_HEARTBEAT_INTERVAL,
                hb_stop.clone(),
            )
        });

        let event_payload = job
            .payload
            .get("promptBlock")
            .or_else(|| job.payload.get("eventPayload"))
            .cloned();
        let exec_res = executor
            .execute_routine_turn(RoutineTurnRequest {
                run_id,
                routine_id,
                execution_id,
                bot_id,
                channel_id: routine.channel_id,
                prompt: routine.prompt.clone(),
                event_payload,
            })
            .await;

        hb_stop.cancel();
        if let Some(task) = hb_task {
            let _ = task.await;
        }

        let final_res = match exec_res {
            Ok(outcome) => {
                if let Some(rid) = created_run_id {
                    let _ = runtime_repo
                        .update_run_status(rid, "completed", outcome.result_summary, None)
                        .await?;
                }
                if let Some(exec_id) = persisted_execution_id {
                    r_repo
                        .update_execution_status_with_run(
                            exec_id,
                            "completed",
                            created_run_id,
                            None,
                        )
                        .await?;
                }
                Ok(())
            }
            Err(err) => {
                let err_msg = err.to_string();
                if let Some(rid) = created_run_id {
                    let _ = runtime_repo
                        .update_run_status(rid, "failed", None, Some(&err_msg))
                        .await;
                }
                if let Some(exec_id) = persisted_execution_id {
                    let _ = r_repo
                        .update_execution_status_with_run(
                            exec_id,
                            "failed",
                            created_run_id,
                            Some(&err_msg),
                        )
                        .await;
                }
                Err(err)
            }
        };

        if let Some(l) = lease {
            let _ = runtime_repo
                .release_bot_lease(l.bot_id, &scope, l.lease_token)
                .await;
        }
        final_res
    }
}
