//! `BotRunExecutor` asynchronous port trait for Spec 005 background execution (`P0-1`).
//!
//! When no executor is injected (prior to Spec 007 `NativeAgentLoop` wiring), Spec 005 queue
//! handlers and curation runners MUST NEVER fabricate `completed`/`blocked` outcomes or advance
//! curation baselines; instead they return retryable `unavailable` or release leases as `deferred`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use botseat_core::enums::{RunStatus, SideEffectState};
use botseat_core::models::Run;
use botseat_db::{DbError, RuntimeRepo};
use chrono::Utc;
use serde_json::Value;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tracing::warn;
use uuid::Uuid;

/// Execution context for a foreground bot turn (`channel_round`, `user_turn`, `question_answered`).
#[derive(Debug, Clone)]
pub struct BotTurnRequest {
    pub run_id: Uuid,
    pub bot_id: Uuid,
    pub channel_id: Uuid,
    pub origin: String,
    pub delivery_id: Option<Uuid>,
    pub user_message_id: Option<Uuid>,
    pub payload: Value,
}

/// Execution context for an isolated subagent run (`subagent_run`).
#[derive(Debug, Clone)]
pub struct SubagentTurnRequest {
    pub run_id: Uuid,
    pub subagent_id: Uuid,
    pub parent_bot_id: Uuid,
    pub parent_channel_id: Option<Uuid>,
    pub subagent_type: String,
    pub prompt: String,
    pub model: Option<String>,
    pub executor_profile: Option<String>,
    pub inference_provider: Option<String>,
    pub inference_reasoning: Option<String>,
    pub task_id: Option<Uuid>,
    pub task_generation: Option<i64>,
    pub workspace_subdir: Option<String>,
}

/// Execution context for a routine execution (`routine_execution`).
#[derive(Debug, Clone)]
pub struct RoutineTurnRequest {
    pub run_id: Uuid,
    pub routine_id: Uuid,
    pub execution_id: Uuid,
    pub bot_id: Option<Uuid>,
    pub channel_id: Option<Uuid>,
    pub prompt: String,
    pub event_payload: Option<Value>,
}

/// Execution context for a daily memory curation run (`origin = "curation"`).
#[derive(Debug, Clone)]
pub struct CurationTurnRequest {
    pub run_id: Uuid,
    pub bot_id: Uuid,
    pub active_fact_count: i64,
    /// Dream apply mode (`Spec 005.2`): apply edits immediately or store proposals.
    pub apply_mode: botseat_core::memory::DreamApplyMode,
    /// Transcript cursor: only messages with a higher sequence are dream material.
    pub message_cursor: i64,
    /// `scheduled` or `manual`.
    pub trigger: String,
}

/// Honest execution outcome returned by a `BotRunExecutor`.
#[derive(Debug, Clone, Default)]
pub struct BotTurnOutcome {
    pub result_summary: Option<Value>,
    /// True when the run hit a soft guardrail (e.g., daily curation retire/write budget) and should
    /// be recorded as `partial` rather than `completed`.
    pub partial: bool,
}

/// Port trait implemented by Spec 007 (`NativeAgentLoop`) and test executors to run real Bot,
/// Subagent, Routine, and Daily Memory Curation turns.
#[async_trait]
pub trait BotRunExecutor: Send + Sync {
    async fn execute_bot_turn(&self, req: BotTurnRequest) -> Result<BotTurnOutcome, DbError>;

    async fn execute_subagent_turn(
        &self,
        req: SubagentTurnRequest,
    ) -> Result<BotTurnOutcome, DbError>;

    async fn execute_routine_turn(
        &self,
        req: RoutineTurnRequest,
    ) -> Result<BotTurnOutcome, DbError>;

    async fn execute_curation_turn(
        &self,
        req: CurationTurnRequest,
    ) -> Result<BotTurnOutcome, DbError>;

    /// Best-effort retraction of any active reply preview (used by `relay.rs` on cancellation).
    async fn retract_reply_preview(
        &self,
        _channel_id: Uuid,
        _bot_id: Uuid,
        _run_id: Uuid,
        _origin: &str,
        _reason: &str,
    ) {
    }

    /// Best-effort purge of turn-scoped secure-fill credential leases on cancellation.
    async fn purge_run_secure_fill(&self, _bot_id: Uuid, _run_id: Uuid) {}
}

/// Build a canonical running `Run` row ready for `RuntimeRepo::insert_run`.
#[allow(clippy::too_many_arguments)]
pub fn build_running_run(
    run_id: Uuid,
    bot_id: Uuid,
    ownership_epoch: i32,
    origin: &str,
    channel_id: Option<Uuid>,
    delivery_id: Option<Uuid>,
    user_message_id: Option<Uuid>,
) -> Run {
    let now = Utc::now();
    Run {
        id: run_id,
        bot_id,
        context_session_id: None,
        user_message_id,
        channel_id,
        delivery_id,
        group_task_id: None,
        outcome_id: None,
        outcome_work_item_id: None,
        outcome_thread_id: None,
        origin: origin.to_owned(),
        status: RunStatus::Running,
        runtime_turn_id: None,
        runtime_engine: "native".to_owned(),
        runtime_adapter_id: None,
        ownership_epoch,
        target_computer_id: None,
        required_isolation_rank: 0,
        desktop_required: false,
        working_directory: None,
        external_side_effect_state: SideEffectState::None,
        pause_reason_code: None,
        request_progress: None,
        request_next_check_at: None,
        memory_review_pending: false,
        background_work_pending: false,
        inference_provider: None,
        inference_model: None,
        inference_fallback: None,
        result_summary: None,
        error: None,
        started_at: Some(now),
        completed_at: None,
        created_at: now,
        updated_at: now,
    }
}

/// Spawn a periodic lease-renewal heartbeat for an active `(bot_id, scope)` lease until `stop` is cancelled.
pub fn spawn_lease_heartbeat(
    pool: PgPool,
    bot_id: Uuid,
    scope: String,
    lease_token: Uuid,
    extend_secs: i64,
    interval: Duration,
    stop: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    spawn_lease_heartbeat_fenced(
        pool,
        bot_id,
        scope,
        lease_token,
        extend_secs,
        interval,
        stop,
        None,
        None,
    )
}

/// Fenced lease heartbeat (`Spec 023` §2.3.1): when lease renewal returns `Ok(false)` (lost
/// ownership), sets `lease_lost` and cancels `exec_cancel` so the stale worker stops immediately.
#[allow(clippy::too_many_arguments)]
pub fn spawn_lease_heartbeat_fenced(
    pool: PgPool,
    bot_id: Uuid,
    scope: String,
    lease_token: Uuid,
    extend_secs: i64,
    interval: Duration,
    stop: CancellationToken,
    lease_lost: Option<Arc<AtomicBool>>,
    exec_cancel: Option<CancellationToken>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let repo = RuntimeRepo::new(pool);
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Skip immediate first tick since lease was just acquired
        ticker.tick().await;
        loop {
            tokio::select! {
                _ = stop.cancelled() => break,
                _ = ticker.tick() => {
                    match repo.renew_bot_lease(bot_id, &scope, lease_token, extend_secs).await {
                        Ok(true) => {}
                        Ok(false) => {
                            warn!(%bot_id, %scope, "Lease heartbeat lost ownership; fencing stale worker");
                            if let Some(ref flag) = lease_lost {
                                flag.store(true, Ordering::Release);
                            }
                            if let Some(ref cancel) = exec_cancel {
                                cancel.cancel();
                            }
                            break;
                        }
                        Err(err) => {
                            warn!(%bot_id, %scope, error = %err, "Failed to renew bot_run_leases heartbeat");
                        }
                    }
                }
            }
        }
    })
}
