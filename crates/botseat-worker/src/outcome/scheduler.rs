//! Periodic Outcome scheduler loop (`P1-5`):
//! - Advances due `scheduled_at <= now()` Agent work items into `dispatch_work_items` jobs
//! - Periodically expires overdue Decisions, emitting `outcome.decision.closed` + `goal.*` events
//! - Enqueues `materialize_outputs` when unmaterialized file outputs exist.

use std::path::PathBuf;
use std::time::Duration;

use botseat_core::enums::JobQueueName;
use botseat_core::models::EnqueueJob;
use botseat_db::{DbError, JobQueueRepo};
use serde_json::json;
use sqlx::PgPool;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::outcome::dispatcher::expire_overdue_decisions_and_notify;
use crate::runtime::WakeupCallback;

/// Summary of one periodic scheduler tick.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OutcomePeriodicReport {
    pub expired_decisions: usize,
    pub enqueued_due_dispatches: usize,
    pub enqueued_materialization: bool,
}

/// Run a single deterministic periodic tick:
/// 1. Expire overdue decisions, emit events, and wake `waiting_decision` work items
/// 2. Enqueue `dispatch_work_items` for Outcomes with due `scheduled_at <= now()` queued items
/// 3. Enqueue `materialize_outputs` if any unmaterialized `kind = 'file'` outputs exist.
pub async fn run_outcome_periodic_tick(
    pool: &PgPool,
    on_event_committed: Option<&WakeupCallback>,
) -> Result<OutcomePeriodicReport, DbError> {
    // 1. Expire overdue decisions & emit events + wake work items
    let mut report = OutcomePeriodicReport {
        expired_decisions: expire_overdue_decisions_and_notify(pool).await?,
        ..Default::default()
    };

    // 2. Find distinct Outcomes with due queued Agent work items (excluding parked `awaiting_reschedule`)
    let due_outcomes: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT wi.outcome_id
        FROM outcome_work_items wi
        INNER JOIN outcomes o ON o.id = wi.outcome_id
        WHERE wi.executor_type = 'agent'
          AND wi.status = 'queued'
          AND wi.scheduled_at IS NOT NULL
          AND wi.scheduled_at <= now()
          AND COALESCE(wi.status_reason, '') NOT IN ('awaiting_reschedule', 'awaiting_runtime')
          AND o.status NOT IN ('accepted', 'completed', 'cancelled', 'failed')
        LIMIT 50
        "#,
    )
    .fetch_all(pool)
    .await?;

    let queue = JobQueueRepo::new(pool.clone());
    for oid in due_outcomes {
        let mut job = EnqueueJob::new(
            JobQueueName::Outcome,
            json!({
                "kind": "dispatch_work_items",
                "outcomeId": oid,
                "actorId": "system",
            }),
        );
        job.dedupe_key = Some(format!("outcome-due-dispatch:{oid}"));
        if queue.enqueue_deduped(&job).await?.is_some() {
            report.enqueued_due_dispatches += 1;
        }
    }

    // 3. Check if any unmaterialized file outputs await background assetization
    let has_pending_files: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM outcome_outputs
            WHERE kind = 'file'
              AND asset_sha256 IS NULL
        )
        "#,
    )
    .fetch_one(pool)
    .await?;

    if has_pending_files {
        let mut mat_job = EnqueueJob::new(
            JobQueueName::Outcome,
            json!({
                "kind": "materialize_outputs",
                "actorId": "system",
            }),
        );
        mat_job.dedupe_key = Some("outcome-periodic-materialize".to_owned());
        if queue.enqueue_deduped(&mat_job).await?.is_some() {
            report.enqueued_materialization = true;
        }
    }

    if (report.expired_decisions > 0 || report.enqueued_due_dispatches > 0)
        && let Some(cb) = on_event_committed
    {
        cb();
    }

    Ok(report)
}

/// Spawn the background Outcome periodic scheduler tied to a `CancellationToken`.
pub fn spawn_outcome_scheduler(
    pool: PgPool,
    _asset_root: PathBuf,
    interval: Duration,
    cancel: CancellationToken,
    on_event_committed: Option<WakeupCallback>,
) -> JoinHandle<()> {
    let poll_interval = interval.max(Duration::from_millis(250));
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(poll_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    debug!("Outcome periodic scheduler stopping on cancellation");
                    break;
                }
                _ = ticker.tick() => {
                    match run_outcome_periodic_tick(&pool, on_event_committed.as_ref()).await {
                        Ok(rep) => {
                            if rep.expired_decisions > 0
                                || rep.enqueued_due_dispatches > 0
                                || rep.enqueued_materialization
                            {
                                debug!(
                                    expired_decisions = rep.expired_decisions,
                                    enqueued_due_dispatches = rep.enqueued_due_dispatches,
                                    enqueued_materialization = rep.enqueued_materialization,
                                    "Outcome periodic scheduler tick processed work"
                                );
                            }
                        }
                        Err(err) => {
                            warn!(error = %err, "Outcome periodic scheduler tick failed");
                        }
                    }
                }
            }
        }
    })
}
