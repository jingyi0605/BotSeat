//! Spec 006 `outcome` queue handler and periodic scheduler registered into `WorkerRuntime`.

pub mod daemon_executor;
pub mod dispatcher;
pub mod scheduler;

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use botseat_core::models::JobRecord;
use botseat_db::DbError;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::outcome::dispatcher::{
    dispatch_eligible_work_items, expire_overdue_decisions_and_notify,
    materialize_pending_file_outputs, process_plan_turn_job, process_triage_job,
};
use crate::runtime::{JobHandler, WakeupCallback};

pub use daemon_executor::DaemonOutcomeTurnExecutor;
pub use dispatcher::{
    DispatchPassReport, MAX_CONCURRENT_WORK_ITEMS_PER_BOT, OutcomeTurnContext, OutcomeTurnExecutor,
    TurnExecutionOutcome, WorkItemExecutionContext, WorkItemExecutionOutcome,
    WorkItemOutputPayload, resolve_safe_worker_output_path,
};
pub use scheduler::{OutcomePeriodicReport, run_outcome_periodic_tick, spawn_outcome_scheduler};

/// Concrete `JobHandler` for `JobQueueName::Outcome`.
pub struct OutcomeQueueHandler {
    pool: PgPool,
    worker_id: String,
    asset_root: PathBuf,
    on_event_committed: Option<WakeupCallback>,
    executor: Option<Arc<dyn OutcomeTurnExecutor>>,
}

impl OutcomeQueueHandler {
    pub fn new(
        pool: PgPool,
        worker_id: String,
        asset_root: PathBuf,
        on_event_committed: Option<WakeupCallback>,
    ) -> Self {
        Self {
            pool,
            worker_id,
            asset_root,
            on_event_committed,
            executor: None,
        }
    }

    /// Inject a concrete `OutcomeTurnExecutor` (reserved for `Spec 007` Agent Runtime and tests).
    pub fn with_executor(mut self, executor: Arc<dyn OutcomeTurnExecutor>) -> Self {
        self.executor = Some(executor);
        self
    }

    fn notify(&self) {
        if let Some(cb) = &self.on_event_committed {
            cb();
        }
    }
}

#[async_trait]
impl JobHandler for OutcomeQueueHandler {
    async fn handle(&self, job: &JobRecord) -> Result<(), DbError> {
        let kind = job
            .payload
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("dispatch_work_items");
        let outcome_id = job
            .payload
            .get("outcomeId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        let turn_id = job
            .payload
            .get("turnId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        let actor_id = job
            .payload
            .get("actorId")
            .and_then(Value::as_str)
            .unwrap_or("system");

        match kind {
            "triage" => {
                if let Some(oid) = outcome_id {
                    process_triage_job(
                        &self.pool,
                        &self.worker_id,
                        oid,
                        turn_id,
                        actor_id,
                        self.executor.as_deref(),
                    )
                    .await?;
                    self.notify();
                }
            }
            "plan_turn" => {
                if let Some(oid) = outcome_id {
                    let plan_mode = job
                        .payload
                        .get("planMode")
                        .and_then(Value::as_str)
                        .unwrap_or("contract_plan");
                    process_plan_turn_job(
                        &self.pool,
                        oid,
                        turn_id,
                        plan_mode,
                        actor_id,
                        self.executor.as_deref(),
                    )
                    .await?;
                    self.notify();
                }
            }
            "dispatch_work_items" => {
                if let Some(oid) = outcome_id {
                    let _ = dispatch_eligible_work_items(
                        &self.pool,
                        oid,
                        actor_id,
                        self.executor.as_deref(),
                    )
                    .await?;
                    self.notify();
                }
            }
            "materialize_outputs" => {
                let _ = materialize_pending_file_outputs(&self.pool, &self.asset_root, 20).await?;
            }
            "expire_decisions" => {
                let expired = expire_overdue_decisions_and_notify(&self.pool).await?;
                if expired > 0 {
                    self.notify();
                }
            }
            _ => {}
        }
        Ok(())
    }
}
