//! Unified atomic enterprise Bot creation + Hub handover ledger registration (`P1-3`, `FP-080`).
//!
//! Guarantees:
//! - Shared by both regular Bot creation (`spec005/bots.rs`) and enterprise role template import (`template_routes.rs`)
//! - Always passes real `created.ownership_epoch` (never hardcoded)
//! - On transient Hub errors (unreachable / 5xx / 429): durably queues `handover.bot_register` in
//!   `82 enterprise_collab_events` and strictly propagates any DB enqueue error (never swallowed)
//! - On permanent Hub rejection (4xx): atomically rolls back/deletes the newly created Bot and its
//!   `bot_dm` channel before returning the error so zero half-baked orphan Bots remain.

use botseat_core::enums::CollabDirection;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{Bot, EnterpriseCollabEvent};
use botseat_db::{Spec005BotRepo, Spec011CollabRepo};
use chrono::Utc;
use serde_json::json;
use tracing::{error, warn};
use uuid::Uuid;

use crate::error::ApiResult;
use crate::state::AppState;

/// Create a Bot (with its initial `bot_dm` channel) and, when in enterprise space, register it
/// with BotSeat Hub's handover authority ledger.
///
/// Returns `(created_bot, dm_channel_id, hub_registered_immediately)`.
pub async fn create_and_register_enterprise_bot(
    state: &AppState,
    bot: &Bot,
) -> ApiResult<(Bot, Uuid, bool)> {
    let repo = Spec005BotRepo::new(state.pool.clone());
    let (created, dm_channel_id) = repo.create_bot_with_dm(bot).await?;

    if !state.config.is_enterprise() {
        return Ok((created, dm_channel_id, false));
    }

    match state
        .enterprise
        .hub_client
        .register_enterprise_bot(
            &state.config,
            created.id,
            &created.owner_user_id,
            created.ownership_epoch,
        )
        .await
    {
        Ok(_) => {
            if created.is_primary {
                crate::enterprise::project_routes::report_primary_bot_to_hub(state, &created).await;
            }
            Ok((created, dm_channel_id, true))
        }
        Err((true, transient_err)) => {
            let ent_id = state
                .config
                .space_env
                .enterprise_id
                .clone()
                .unwrap_or_else(|| "enterprise".to_owned());
            let collab_repo = Spec011CollabRepo::new(state.pool.clone());
            let now = Utc::now();
            warn!(
                bot_id = %created.id,
                enterprise_id = %ent_id,
                ownership_epoch = created.ownership_epoch,
                error = ?transient_err,
                "Transient Hub failure during bot registration; enqueueing durable outbox retry"
            );
            // Strictly propagate DB failure (NEVER swallow with `let _ =`)
            if let Err(db_err) = collab_repo
                .record_collab_event_idempotent(&EnterpriseCollabEvent {
                    id: new_uuid_v7(),
                    direction: CollabDirection::Outbound,
                    enterprise_id: ent_id,
                    dedupe_key: format!("bot-register:{}", created.id),
                    event_type: "handover.bot_register".to_owned(),
                    hub_delegation_id: None,
                    hub_channel_id: None,
                    payload: json!({
                        "botId": created.id,
                        "enterpriseId": state.config.space_env.enterprise_id,
                        "ownerUserId": created.owner_user_id,
                        "ownershipEpoch": created.ownership_epoch,
                        "instanceId": state.config.instance_id,
                    }),
                    status: "pending".to_owned(),
                    attempts: 0,
                    available_at: now,
                    processed_at: None,
                    last_error: Some("deferred_hub_register".to_owned()),
                    created_at: now,
                })
                .await
            {
                let _ = rollback_unregistered_bot(state, created.id, dm_channel_id).await;
                return Err(db_err.into());
            }
            if created.is_primary {
                crate::enterprise::project_routes::report_primary_bot_to_hub(state, &created).await;
            }
            Ok((created, dm_channel_id, false))
        }
        Err((false, permanent_err)) => {
            warn!(
                bot_id = %created.id,
                error = ?permanent_err,
                "Hub permanently rejected enterprise bot registration (4xx); rolling back local bot"
            );
            rollback_unregistered_bot(state, created.id, dm_channel_id).await?;
            Err(permanent_err)
        }
    }
}

async fn rollback_unregistered_bot(
    state: &AppState,
    bot_id: Uuid,
    dm_channel_id: Uuid,
) -> ApiResult<()> {
    let mut tx = state.pool.begin().await?;
    sqlx::query("DELETE FROM channels WHERE id = $1")
        .bind(dm_channel_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM bots WHERE id = $1")
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;
    if let Err(e) = tx.commit().await {
        error!(bot_id = %bot_id, error = %e, "Failed committing rollback of unregistered enterprise bot");
        return Err(e.into());
    }
    Ok(())
}
