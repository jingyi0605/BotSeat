//! Group relay & coordinated delegation execution, scoped `bot_run_leases(bot_id, scope)` fencing
//! with periodic lease heartbeat renewal, real `runs` lifecycle tracking, bot provisioning retry
//! completion, and subagent job handling (`FP-026`, `FP-033`, `FP-034`, `FP-035`).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::enums::ChannelDeliveryStatus;
use botseat_core::event_topics;
use botseat_core::group::BotLeaseScope;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{JobRecord, NewEvent};
use botseat_db::{DbError, EventLogRepo, RuntimeRepo, Spec005BotRepo, Spec005GroupRepo};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::runtime::JobHandler;
use crate::spec005::curation::run_curation_for_bot;
use crate::spec005::executor::{
    BotRunExecutor, BotTurnRequest, SubagentTurnRequest, build_running_run, spawn_lease_heartbeat,
};

const FOREGROUND_LEASE_SECS: i64 = 60;
const LEASE_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

pub struct BotWakeQueueHandler {
    pool: PgPool,
    worker_id: String,
    executor: Option<Arc<dyn BotRunExecutor>>,
}

impl BotWakeQueueHandler {
    pub fn new(pool: PgPool, worker_id: String, executor: Option<Arc<dyn BotRunExecutor>>) -> Self {
        Self {
            pool,
            worker_id,
            executor,
        }
    }

    fn require_executor(&self) -> Result<&Arc<dyn BotRunExecutor>, DbError> {
        self.executor.as_ref().ok_or_else(|| {
            DbError::Core(CoreError::unavailable(
                "bot_run_executor_unconfigured",
                "BotRunExecutor is not configured yet; deferring job for retry without fabricating completion",
            ))
        })
    }

    /// Process a queued `channel_round` by iterating its pending `channel_deliveries`
    /// while holding each bot's `foreground` lease (`bot_run_leases(bot_id, 'foreground')`),
    /// creating real `runs` rows and renewing leases while the injected `BotRunExecutor` runs.
    pub async fn process_channel_round(&self, round_id: Uuid) -> Result<usize, DbError> {
        let executor = self.require_executor()?;

        let round_row = sqlx::query("SELECT channel_id FROM channel_rounds WHERE id = $1")
            .bind(round_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(round_row) = round_row else {
            return Ok(0);
        };
        let channel_id: Uuid = round_row.try_get("channel_id")?;

        let deliveries = sqlx::query(
            r#"
            SELECT id, bot_id
            FROM channel_deliveries
            WHERE round_id = $1 AND status IN ('pending', 'queued')
            ORDER BY ordinal ASC
            "#,
        )
        .bind(round_id)
        .fetch_all(&self.pool)
        .await?;

        sqlx::query(
            "UPDATE channel_rounds SET status = 'running', updated_at = now() WHERE id = $1 AND status = 'queued'",
        )
        .bind(round_id)
        .execute(&self.pool)
        .await?;

        let runtime_repo = RuntimeRepo::new(self.pool.clone());
        let bot_repo = Spec005BotRepo::new(self.pool.clone());
        let group_repo = Spec005GroupRepo::new(self.pool.clone());
        let mut completed = 0usize;

        for row in deliveries {
            let delivery_id: Uuid = row.try_get("id")?;
            let bot_id: Uuid = row.try_get("bot_id")?;
            let run_id = new_uuid_v7();
            let scope = BotLeaseScope::Foreground.as_scope_key();

            let Some(lease) = runtime_repo
                .acquire_bot_lease(
                    bot_id,
                    &scope,
                    run_id,
                    &self.worker_id,
                    FOREGROUND_LEASE_SECS,
                )
                .await?
            else {
                // Bot foreground scope is busy; let retry requeue cleanly
                return Err(DbError::Core(CoreError::unavailable(
                    "bot_foreground_busy",
                    format!("Bot {bot_id} foreground lease is currently held"),
                )));
            };

            let ownership_epoch = bot_repo
                .get_bot(bot_id)
                .await?
                .map(|b| b.ownership_epoch)
                .unwrap_or(1);

            let run = build_running_run(
                run_id,
                bot_id,
                ownership_epoch,
                "group",
                Some(channel_id),
                Some(delivery_id),
                None,
            );
            if let Err(err) = runtime_repo.insert_run(&run).await {
                let _ = runtime_repo
                    .release_bot_lease(bot_id, &scope, lease.lease_token)
                    .await;
                return Err(err);
            }

            sqlx::query(
                "UPDATE channel_deliveries SET status = 'processing', run_id = $2, started_at = now(), updated_at = now() WHERE id = $1",
            )
            .bind(delivery_id)
            .bind(run_id)
            .execute(&self.pool)
            .await?;

            let hb_stop = CancellationToken::new();
            let hb_task = spawn_lease_heartbeat(
                self.pool.clone(),
                bot_id,
                scope.clone(),
                lease.lease_token,
                FOREGROUND_LEASE_SECS,
                LEASE_HEARTBEAT_INTERVAL,
                hb_stop.clone(),
            );

            let exec_res = executor
                .execute_bot_turn(BotTurnRequest {
                    run_id,
                    bot_id,
                    channel_id,
                    origin: "group".to_owned(),
                    delivery_id: Some(delivery_id),
                    user_message_id: None,
                    payload: json!({
                        "kind": "channel_round",
                        "roundId": round_id,
                        "deliveryId": delivery_id,
                    }),
                })
                .await;

            hb_stop.cancel();
            let _ = hb_task.await;

            match exec_res {
                Ok(outcome) => {
                    let _ = runtime_repo
                        .update_run_status(run_id, "completed", outcome.result_summary, None)
                        .await?;
                    // Complete delivery (also evaluates coordinated unreported-subtask auto-block & barrier)
                    let _ = group_repo
                        .complete_delivery(delivery_id, ChannelDeliveryStatus::Completed, None)
                        .await?;
                    let _ = runtime_repo
                        .release_bot_lease(bot_id, &scope, lease.lease_token)
                        .await?;
                    completed += 1;
                }
                Err(err) => {
                    let err_msg = err.to_string();
                    let _ = runtime_repo
                        .update_run_status(run_id, "failed", None, Some(&err_msg))
                        .await;
                    let _ = group_repo
                        .complete_delivery(
                            delivery_id,
                            ChannelDeliveryStatus::Failed,
                            Some(&err_msg),
                        )
                        .await;
                    let _ = runtime_repo
                        .release_bot_lease(bot_id, &scope, lease.lease_token)
                        .await;
                    return Err(err);
                }
            }
        }

        Ok(completed)
    }

    /// Process a direct foreground DM turn (`user_turn` or `question_answered`).
    pub async fn process_direct_bot_turn(
        &self,
        bot_id: Uuid,
        channel_id: Uuid,
        user_message_id: Option<Uuid>,
        payload: Value,
    ) -> Result<Uuid, DbError> {
        let executor = self.require_executor()?;
        let runtime_repo = RuntimeRepo::new(self.pool.clone());
        let bot_repo = Spec005BotRepo::new(self.pool.clone());
        let run_id = new_uuid_v7();
        let scope = BotLeaseScope::Foreground.as_scope_key();

        let Some(lease) = runtime_repo
            .acquire_bot_lease(
                bot_id,
                &scope,
                run_id,
                &self.worker_id,
                FOREGROUND_LEASE_SECS,
            )
            .await?
        else {
            return Err(DbError::Core(CoreError::unavailable(
                "bot_foreground_busy",
                format!("Bot {bot_id} foreground lease is currently held"),
            )));
        };

        let ownership_epoch = bot_repo
            .get_bot(bot_id)
            .await?
            .map(|b| b.ownership_epoch)
            .unwrap_or(1);

        let run = build_running_run(
            run_id,
            bot_id,
            ownership_epoch,
            "user",
            Some(channel_id),
            None,
            user_message_id,
        );
        if let Err(err) = runtime_repo.insert_run(&run).await {
            let _ = runtime_repo
                .release_bot_lease(bot_id, &scope, lease.lease_token)
                .await;
            return Err(err);
        }

        let hb_stop = CancellationToken::new();
        let hb_task = spawn_lease_heartbeat(
            self.pool.clone(),
            bot_id,
            scope.clone(),
            lease.lease_token,
            FOREGROUND_LEASE_SECS,
            LEASE_HEARTBEAT_INTERVAL,
            hb_stop.clone(),
        );

        let exec_res = executor
            .execute_bot_turn(BotTurnRequest {
                run_id,
                bot_id,
                channel_id,
                origin: "user".to_owned(),
                delivery_id: None,
                user_message_id,
                payload,
            })
            .await;

        hb_stop.cancel();
        let _ = hb_task.await;

        match exec_res {
            Ok(outcome) => {
                let _ = runtime_repo
                    .update_run_status(run_id, "completed", outcome.result_summary, None)
                    .await?;
                let _ = runtime_repo
                    .release_bot_lease(bot_id, &scope, lease.lease_token)
                    .await?;
                Ok(run_id)
            }
            Err(err) => {
                let err_msg = err.to_string();
                let _ = runtime_repo
                    .update_run_status(run_id, "failed", None, Some(&err_msg))
                    .await;
                let _ = runtime_repo
                    .release_bot_lease(bot_id, &scope, lease.lease_token)
                    .await;
                Err(err)
            }
        }
    }

    pub async fn process_subagent_job(&self, subagent_id: Uuid) -> Result<(), DbError> {
        let executor = self.require_executor()?;
        let group_repo = Spec005GroupRepo::new(self.pool.clone());
        let Some(sub) = group_repo.get_subagent(subagent_id).await? else {
            return Ok(());
        };
        if !matches!(sub.status.as_str(), "queued" | "running") {
            return Ok(());
        }

        let runtime_repo = RuntimeRepo::new(self.pool.clone());
        let bot_repo = Spec005BotRepo::new(self.pool.clone());
        let run_id = new_uuid_v7();
        let scope = format!("subagent:{subagent_id}");

        let Some(lease) = runtime_repo
            .acquire_bot_lease(
                sub.parent_bot_id,
                &scope,
                run_id,
                &self.worker_id,
                FOREGROUND_LEASE_SECS,
            )
            .await?
        else {
            return Err(DbError::Core(CoreError::unavailable(
                "subagent_lease_busy",
                format!("Subagent {subagent_id} lease is currently held"),
            )));
        };

        let ownership_epoch = bot_repo
            .get_bot(sub.parent_bot_id)
            .await?
            .map(|b| b.ownership_epoch)
            .unwrap_or(1);
        let run = build_running_run(
            run_id,
            sub.parent_bot_id,
            ownership_epoch,
            "subagent",
            sub.parent_channel_id,
            None,
            None,
        );
        if let Err(err) = runtime_repo.insert_run(&run).await {
            let _ = runtime_repo
                .release_bot_lease(sub.parent_bot_id, &scope, lease.lease_token)
                .await;
            return Err(err);
        }

        sqlx::query("UPDATE subagents SET current_run_id = $2, updated_at = now() WHERE id = $1")
            .bind(subagent_id)
            .bind(run_id)
            .execute(&self.pool)
            .await?;
        let _ = group_repo
            .update_subagent_status(subagent_id, "running", None, None)
            .await?;

        let hb_stop = CancellationToken::new();
        let hb_task = spawn_lease_heartbeat(
            self.pool.clone(),
            sub.parent_bot_id,
            scope.clone(),
            lease.lease_token,
            FOREGROUND_LEASE_SECS,
            LEASE_HEARTBEAT_INTERVAL,
            hb_stop.clone(),
        );

        let exec_res = executor
            .execute_subagent_turn(SubagentTurnRequest {
                run_id,
                subagent_id,
                parent_bot_id: sub.parent_bot_id,
                parent_channel_id: sub.parent_channel_id,
                subagent_type: sub.subagent_type.clone(),
                prompt: sub.prompt.clone(),
                model: sub.model.clone(),
            })
            .await;

        hb_stop.cancel();
        let _ = hb_task.await;

        match exec_res {
            Ok(outcome) => {
                let _ = runtime_repo
                    .update_run_status(run_id, "completed", outcome.result_summary.clone(), None)
                    .await?;
                let _ = group_repo
                    .update_subagent_status(subagent_id, "completed", outcome.result_summary, None)
                    .await?;
                let _ = runtime_repo
                    .release_bot_lease(sub.parent_bot_id, &scope, lease.lease_token)
                    .await?;
                Ok(())
            }
            Err(err) => {
                let err_msg = err.to_string();
                let _ = runtime_repo
                    .update_run_status(run_id, "failed", None, Some(&err_msg))
                    .await;
                let _ = group_repo
                    .update_subagent_status(subagent_id, "failed", None, Some(&err_msg))
                    .await;
                let _ = runtime_repo
                    .release_bot_lease(sub.parent_bot_id, &scope, lease.lease_token)
                    .await;
                Err(err)
            }
        }
    }
}

#[async_trait]
impl JobHandler for BotWakeQueueHandler {
    async fn handle(&self, job: &JobRecord) -> Result<(), DbError> {
        let kind = job
            .payload
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            "channel_round" => {
                if let Some(rid) = job
                    .payload
                    .get("roundId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
                {
                    let _ = self.process_channel_round(rid).await?;
                }
            }
            "subagent_run" => {
                if let Some(sid) = job
                    .payload
                    .get("subagentId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
                {
                    self.process_subagent_job(sid).await?;
                }
            }
            "user_turn" | "question_answered" => {
                let bot_id = job
                    .payload
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let channel_id = job
                    .payload
                    .get("channelId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok());
                let user_msg_id = if kind == "user_turn" {
                    job.payload
                        .get("messageId")
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s).ok())
                } else {
                    None
                };
                if let (Some(bid), Some(cid)) = (bot_id, channel_id) {
                    let _ = self
                        .process_direct_bot_turn(bid, cid, user_msg_id, job.payload.clone())
                        .await?;
                }
            }
            "memory_curation" => {
                if let Some(bid) = job
                    .payload
                    .get("botId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s).ok())
                {
                    let exec_ref = self.require_executor()?;
                    let _ = run_curation_for_bot(
                        &self.pool,
                        bid,
                        &self.worker_id,
                        Some(exec_ref.as_ref()),
                    )
                    .await?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub struct BotProvisionQueueHandler {
    pool: PgPool,
}

impl BotProvisionQueueHandler {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl JobHandler for BotProvisionQueueHandler {
    async fn handle(&self, job: &JobRecord) -> Result<(), DbError> {
        let Some(bot_id) = job
            .payload
            .get("botId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE bots SET status = 'active', updated_at = now() WHERE id = $1 AND status = 'provisioning'",
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;
        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::BOT_READY.to_owned(),
                entity_id: Some(bot_id.to_string()),
                payload: json!({ "botId": bot_id, "status": "active" }),
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
