//! Worker-side ACP event projection into PG17 (`run_items`, `run_side_effects`,
//! `model_usage_records`, and `runs.pause_reason_code`) + sole-owner verification gate (`FP-057`).

use botseat_core::CoreError;
use botseat_core::enums::{AccountingStatus, RunItemKind, RunStatus, SideEffectState, SpaceType};
use botseat_core::models::{ModelUsageRecord, RunItem, RunSideEffect};
use botseat_core::new_uuid_v7;
use botseat_db::{ModelUsageRepo, RuntimeRepo};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedAcpEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub payload: Value,
}

#[derive(Debug, Clone)]
pub struct AcpProjectionContext {
    pub run_id: Uuid,
    pub bot_id: Uuid,
    pub owner_user_id: String,
    pub ownership_epoch: i32,
    pub space_type: SpaceType,
    pub space_id: String,
    pub computer_id: Option<Uuid>,
    pub adapter_id: String,
    pub provider_id: String,
    pub model_id: String,
}

/// Projects ACP NDJSON events into PostgreSQL 17 with honest accounting and side-effect safety.
pub struct AcpEventProjector {
    pool: PgPool,
}

impl AcpEventProjector {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn project_events(
        &self,
        ctx: &AcpProjectionContext,
        events: &[ProjectedAcpEvent],
    ) -> Result<(), CoreError> {
        let rt_repo = RuntimeRepo::new(self.pool.clone());
        let usage_repo = ModelUsageRepo::new(self.pool.clone());
        let mut seq = 0i32;

        for ev in events {
            let now = Utc::now();
            match ev.event_type.as_str() {
                "usage.reported" => {
                    let status: AccountingStatus = ev
                        .payload
                        .get("usageStatus")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown")
                        .parse()
                        .unwrap_or(AccountingStatus::Unknown);
                    let invocation_id = ev
                        .payload
                        .get("invocationId")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("acp-{}", ctx.run_id));

                    // Honest accounting: NEVER substitute 0 when accounting_status != known!
                    let (in_tok, out_tok, cache_read, reasoning) =
                        if status == AccountingStatus::Known {
                            (
                                ev.payload.get("inputTokens").and_then(|v| v.as_i64()),
                                ev.payload.get("outputTokens").and_then(|v| v.as_i64()),
                                ev.payload.get("cachedInputTokens").and_then(|v| v.as_i64()),
                                ev.payload.get("reasoningTokens").and_then(|v| v.as_i64()),
                            )
                        } else {
                            (None, None, None, None)
                        };

                    let rec = ModelUsageRecord {
                        id: new_uuid_v7(),
                        invocation_id,
                        space_mode: ctx.space_type,
                        space_id: ctx.space_id.clone(),
                        owner_user_id: ctx.owner_user_id.clone(),
                        bot_id: Some(ctx.bot_id),
                        ownership_epoch: ctx.ownership_epoch,
                        run_id: Some(ctx.run_id),
                        subagent_id: None,
                        capability: "chat".to_owned(),
                        task_kind: "acp_turn".to_owned(),
                        runtime_engine: "acp".to_owned(),
                        adapter_id: Some(ctx.adapter_id.clone()),
                        provider_id: ctx.provider_id.clone(),
                        model_id: ctx.model_id.clone(),
                        accounting_status: status,
                        input_tokens: in_tok,
                        output_tokens: out_tok,
                        cache_read_tokens: cache_read,
                        cache_write_tokens: None,
                        reasoning_tokens: reasoning,
                        cost_micros: None,
                        reported_to_hub_at: None,
                        created_at: now,
                    };
                    // Idempotent upsert on `invocation_id` so proxy-side & projector-side usage
                    // events for the same ACP turn NEVER double-count (`P1-4`).
                    let _ = usage_repo.record_usage_idempotent(&rec).await;
                }
                "side_effect.recorded" => {
                    let action_id = ev
                        .payload
                        .get("actionId")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("act-{}", new_uuid_v7()));
                    let state: SideEffectState = ev
                        .payload
                        .get("state")
                        .and_then(|v| v.as_str())
                        .unwrap_or("pending_verify")
                        .parse()
                        .unwrap_or(SideEffectState::PendingVerify);
                    let se = RunSideEffect {
                        id: new_uuid_v7(),
                        action_id,
                        run_id: ctx.run_id,
                        bot_id: Some(ctx.bot_id),
                        computer_id: ctx.computer_id,
                        action_type: ev
                            .payload
                            .get("actionType")
                            .and_then(|v| v.as_str())
                            .unwrap_or("external_write")
                            .to_owned(),
                        classification: ev
                            .payload
                            .get("classification")
                            .and_then(|v| v.as_str())
                            .unwrap_or("external_side_effect")
                            .to_owned(),
                        target_summary: ev
                            .payload
                            .get("targetSummary")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned),
                        external_ref: ev
                            .payload
                            .get("externalRef")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned),
                        state,
                        verification_decision: None,
                        verified_by_user_id: None,
                        created_at: now,
                        updated_at: now,
                    };
                    rt_repo
                        .insert_side_effect(&se)
                        .await
                        .map_err(|e| e.to_core_error())?;
                }
                "turn.completed" => {
                    let pause_reason = ev.payload.get("pauseReasonCode").and_then(|v| v.as_str());
                    let se_state: SideEffectState = ev
                        .payload
                        .get("externalSideEffectState")
                        .and_then(|v| v.as_str())
                        .unwrap_or("none")
                        .parse()
                        .unwrap_or(SideEffectState::None);
                    let run_status = if pause_reason.is_some() {
                        RunStatus::Interrupted
                    } else {
                        RunStatus::Completed
                    };
                    rt_repo
                        .update_run_pause_state(ctx.run_id, run_status, pause_reason, se_state)
                        .await
                        .map_err(|e| e.to_core_error())?;
                }
                _ => {
                    seq += 1;
                    let kind = match ev.event_type.as_str() {
                        "reasoning" => RunItemKind::Reasoning,
                        "command" => RunItemKind::Command,
                        "file_change" => RunItemKind::FileChange,
                        "tool" => RunItemKind::Tool,
                        "compaction" => RunItemKind::Compaction,
                        "error" => RunItemKind::Error,
                        _ => RunItemKind::AgentMessage,
                    };
                    let item = RunItem {
                        id: new_uuid_v7(),
                        run_id: ctx.run_id,
                        sequence: seq,
                        kind,
                        status: "completed".to_owned(),
                        payload: ev.payload.clone(),
                        created_at: now,
                        updated_at: now,
                    };
                    rt_repo
                        .insert_run_item(&item)
                        .await
                        .map_err(|e| e.to_core_error())?;
                }
            }
        }

        Ok(())
    }

    /// Sole-owner human verification of pending external side effects before allowing a paused
    /// ACP run (`paused_needs_verification`) to resume (`FP-057`).
    pub async fn verify_and_resume(
        &self,
        run_id: Uuid,
        bot_owner_user_id: &str,
        bot_ownership_epoch: i32,
        run_ownership_epoch: i32,
        actor_user_id: &str,
        decision: &str,
    ) -> Result<usize, CoreError> {
        if actor_user_id != bot_owner_user_id || bot_ownership_epoch != run_ownership_epoch {
            return Err(CoreError::forbidden(
                "sole_owner_verification_required",
                "Only the sole current owner at matching ownership_epoch may verify pending external side effects",
            ));
        }

        let rt_repo = RuntimeRepo::new(self.pool.clone());
        let pending = rt_repo
            .list_side_effects(run_id)
            .await
            .map_err(|e| e.to_core_error())?;
        let mut confirmed_count = 0usize;
        for se in pending {
            if se.state == SideEffectState::PendingVerify
                && rt_repo
                    .verify_side_effect(&se.action_id, decision, actor_user_id)
                    .await
                    .map_err(|e| e.to_core_error())?
            {
                confirmed_count += 1;
            }
        }
        let next_status = if decision == "abort" {
            RunStatus::Cancelled
        } else {
            RunStatus::Queued
        };
        rt_repo
            .update_run_pause_state(run_id, next_status, None, SideEffectState::Confirmed)
            .await
            .map_err(|e| e.to_core_error())?;
        Ok(confirmed_count)
    }
}
