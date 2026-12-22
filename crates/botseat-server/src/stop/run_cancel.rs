//! Single run cancel (`POST /api/v0/runs/:id/cancel`) with queued advisory-lock fencing,
//! undispatched `409/400` cancellation fence + follow-up `turnCancel`, subagent stop, and
//! idempotent group-chat delivery settlement so the next member continues seamlessly (`FP-024`).

use botseat_core::enums::JobQueueName;
use botseat_core::event_topics;
use botseat_core::models::{EnqueueJob, NewEvent};
use botseat_db::{EventLogRepo, JobQueueRepo};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::activity::panel::assert_bot_ownership;
use crate::auth::AuthContext;
use crate::computer_client::TurnCancelOutcome;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::stop::{
    clear_run_cancel_pending, compute_background_work_pending, resolve_computer_base_url,
    stop_subagents_recursive,
};

/// `POST /api/v0/runs/:id/cancel`
pub async fn cancel_run(state: &AppState, auth: &AuthContext, run_id: Uuid) -> ApiResult<Value> {
    let row = sqlx::query(
        r#"
        SELECT id, bot_id, channel_id, delivery_id, status, target_computer_id, result_summary
        FROM runs
        WHERE id = $1
        "#,
    )
    .bind(run_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("run_not_found", "Run not found"))?;

    let bot_id: Uuid = row.try_get("bot_id")?;
    let delivery_id: Option<Uuid> = row.try_get("delivery_id")?;
    let status: String = row.try_get("status")?;
    let target_computer_id: Option<Uuid> = row.try_get("target_computer_id")?;
    let result_summary: Option<Value> = row.try_get("result_summary")?;
    let cancel_transport_pending = result_summary
        .as_ref()
        .and_then(|v| v.get("cancelTransportPending"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    assert_bot_ownership(state, auth, bot_id).await?;

    let final_status: String;

    match status.as_str() {
        "queued" => {
            // Serialize with worker claim lock `bot-run-claim:<botId>`
            let mut tx = state.pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(hashtext('bot-run-claim:' || $1))")
                .bind(bot_id.to_string())
                .execute(&mut *tx)
                .await?;

            let cur_status: String =
                sqlx::query_scalar("SELECT status FROM runs WHERE id = $1 FOR UPDATE")
                    .bind(run_id)
                    .fetch_one(&mut *tx)
                    .await?;

            if cur_status == "queued" {
                sqlx::query(
                    "UPDATE runs SET status = 'cancelled', completed_at = now(), updated_at = now() WHERE id = $1",
                )
                .bind(run_id)
                .execute(&mut *tx)
                .await?;

                cancel_pending_jobs_for_run(&mut tx, run_id).await?;

                EventLogRepo::append_in_tx(
                    &mut tx,
                    &NewEvent {
                        topic: event_topics::RUN_CANCELLED.to_owned(),
                        entity_id: Some(run_id.to_string()),
                        payload: json!({
                            "runId": run_id,
                            "botId": bot_id,
                            "reason": "cancelled_by_user",
                        }),
                    },
                )
                .await?;
                tx.commit().await?;
                state.wakeup.notify();

                final_status = "cancelled".to_owned();
            } else {
                tx.commit().await?;
                final_status = cur_status;
            }
        }
        "running" => {
            let computer_url = resolve_computer_base_url(state, target_computer_id, bot_id).await;
            if let Some(url) = computer_url {
                match state.computer.cancel_turn(&url, run_id).await {
                    TurnCancelOutcome::Cancelled => {
                        let mut tx = state.pool.begin().await?;
                        sqlx::query(
                            r#"
                            UPDATE runs
                            SET status = 'cancelled',
                                result_summary = jsonb_set(COALESCE(result_summary, '{}'::jsonb), '{cancelTransportPending}', 'false'::jsonb),
                                completed_at = COALESCE(completed_at, now()),
                                updated_at = now()
                            WHERE id = $1 AND status = 'running'
                            "#,
                        )
                        .bind(run_id)
                        .execute(&mut *tx)
                        .await?;
                        EventLogRepo::append_in_tx(
                            &mut tx,
                            &NewEvent {
                                topic: event_topics::RUN_CANCEL_REQUESTED.to_owned(),
                                entity_id: Some(run_id.to_string()),
                                payload: json!({
                                    "runId": run_id,
                                    "botId": bot_id,
                                }),
                            },
                        )
                        .await?;
                        tx.commit().await?;
                        state.wakeup.notify();
                        final_status = "cancelled".to_owned();
                    }
                    TurnCancelOutcome::NotDispatched => {
                        // Undispatched cancellation dead-zone convergence (Spec 004 §2.3.6):
                        // 1. Write DB `cancelled` fence with `cancelTransportPending = true` FIRST
                        let mut tx = state.pool.begin().await?;
                        sqlx::query(
                            r#"
                            UPDATE runs
                            SET status = 'cancelled',
                                result_summary = jsonb_set(COALESCE(result_summary, '{}'::jsonb), '{cancelTransportPending}', 'true'::jsonb),
                                completed_at = COALESCE(completed_at, now()),
                                updated_at = now()
                            WHERE id = $1 AND status IN ('queued', 'running')
                            "#,
                        )
                        .bind(run_id)
                        .execute(&mut *tx)
                        .await?;
                        cancel_pending_jobs_for_run(&mut tx, run_id).await?;
                        EventLogRepo::append_in_tx(
                            &mut tx,
                            &NewEvent {
                                topic: event_topics::RUN_CANCELLED.to_owned(),
                                entity_id: Some(run_id.to_string()),
                                payload: json!({
                                    "runId": run_id,
                                    "botId": bot_id,
                                    "undispatchedFenced": true,
                                }),
                            },
                        )
                        .await?;
                        tx.commit().await?;
                        state.wakeup.notify();

                        // 2. Follow-up `turnCancel` to cover in-flight dispatch race
                        match state.computer.cancel_turn(&url, run_id).await {
                            TurnCancelOutcome::TransportError(err) => {
                                return Err(ApiError::unavailable(
                                    "turn_cancel_incomplete",
                                    format!("Follow-up turn cancel failed: {err}"),
                                ));
                            }
                            TurnCancelOutcome::Cancelled | TurnCancelOutcome::NotDispatched => {
                                clear_run_cancel_pending(&state.pool, run_id).await?;
                            }
                        }

                        final_status = "cancelled".to_owned();
                    }
                    TurnCancelOutcome::TransportError(err) => {
                        return Err(ApiError::unavailable(
                            "turn_cancel_incomplete",
                            format!("Failed to cancel active turn on computer: {err}"),
                        ));
                    }
                }
            } else {
                // No external computer endpoint configured -> fence directly in DB
                let mut tx = state.pool.begin().await?;
                sqlx::query(
                    "UPDATE runs SET status = 'cancelled', completed_at = COALESCE(completed_at, now()), updated_at = now() WHERE id = $1 AND status IN ('queued', 'running')",
                )
                .bind(run_id)
                .execute(&mut *tx)
                .await?;
                cancel_pending_jobs_for_run(&mut tx, run_id).await?;
                EventLogRepo::append_in_tx(
                    &mut tx,
                    &NewEvent {
                        topic: event_topics::RUN_CANCELLED.to_owned(),
                        entity_id: Some(run_id.to_string()),
                        payload: json!({
                            "runId": run_id,
                            "botId": bot_id,
                        }),
                    },
                )
                .await?;
                tx.commit().await?;
                state.wakeup.notify();
                final_status = "cancelled".to_owned();
            }
        }
        "cancelled" => {
            // Retry path after a previous 503 `turn_cancel_incomplete`: re-issue unconfirmed `turnCancel`
            if cancel_transport_pending
                && let Some(url) =
                    resolve_computer_base_url(state, target_computer_id, bot_id).await
            {
                match state.computer.cancel_turn(&url, run_id).await {
                    TurnCancelOutcome::TransportError(err) => {
                        return Err(ApiError::unavailable(
                            "turn_cancel_incomplete",
                            format!("Retry turn cancel failed: {err}"),
                        ));
                    }
                    TurnCancelOutcome::Cancelled | TurnCancelOutcome::NotDispatched => {
                        clear_run_cancel_pending(&state.pool, run_id).await?;
                    }
                }
            }
            final_status = "cancelled".to_owned();
        }
        other => {
            final_status = other.to_owned();
        }
    }

    // Stop associated subagents (and retry any subagents with `cancelTransportPending = true`)
    if let Err(err) = stop_subagents_recursive(state, &[run_id]).await {
        return Err(ApiError::unavailable(
            "turn_cancel_incomplete",
            format!("Subagent cancellation incomplete: {err}"),
        ));
    }

    // Release lease only for terminal runs
    if matches!(
        final_status.as_str(),
        "cancelled" | "completed" | "failed" | "interrupted"
    ) {
        let _ = sqlx::query("DELETE FROM bot_run_leases WHERE run_id = $1")
            .bind(run_id)
            .execute(&state.pool)
            .await;
    }

    // Whenever the run is `cancelled` and bound to a group delivery, idempotently settle
    // the delivery and advance the relay (covers both first-pass and 503-retry convergence!).
    if final_status == "cancelled"
        && let Some(deliv_id) = delivery_id
    {
        complete_delivery_and_advance_relay(state, deliv_id, "failed", "cancelled_by_user").await?;
    }

    let background_work_pending = compute_background_work_pending(&state.pool, &[run_id]).await?;

    Ok(json!({
        "ok": true,
        "status": final_status,
        "backgroundWorkPending": background_work_pending,
    }))
}

async fn cancel_pending_jobs_for_run(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        UPDATE job_queue
        SET status = 'cancelled',
            lease_token = NULL,
            locked_by = NULL,
            lease_expires_at = NULL,
            updated_at = now()
        WHERE status IN ('queued', 'running')
          AND payload->>'runId' = $1
        "#,
    )
    .bind(run_id.to_string())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Idempotently settle a cancelled group-chat `channel_deliveries` row and advance the
/// `channel_rounds` relay to the next pending member (or complete the round if none remain).
pub async fn complete_delivery_and_advance_relay(
    state: &AppState,
    delivery_id: Uuid,
    terminal_status: &str,
    error_reason: &str,
) -> ApiResult<()> {
    let mut tx = state.pool.begin().await?;

    let deliv = sqlx::query(
        r#"
        SELECT id, round_id, bot_id, ordinal, status
        FROM channel_deliveries
        WHERE id = $1
        FOR UPDATE
        "#,
    )
    .bind(delivery_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some(row) = deliv else {
        tx.commit().await?;
        return Ok(());
    };

    let current_status: String = row.try_get("status")?;
    let round_id: Uuid = row.try_get("round_id")?;
    let bot_id: Uuid = row.try_get("bot_id")?;

    // Idempotent guard: already terminal
    if matches!(current_status.as_str(), "completed" | "failed" | "skipped") {
        tx.commit().await?;
        return Ok(());
    }

    sqlx::query(
        r#"
        UPDATE channel_deliveries
        SET status = $2,
            error = $3,
            completed_at = now(),
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(delivery_id)
    .bind(terminal_status)
    .bind(error_reason)
    .execute(&mut *tx)
    .await?;

    // Check next pending delivery in this round
    let next_row = sqlx::query(
        r#"
        SELECT id, bot_id, ordinal
        FROM channel_deliveries
        WHERE round_id = $1
          AND status = 'pending'
        ORDER BY ordinal ASC
        LIMIT 1
        FOR UPDATE
        "#,
    )
    .bind(round_id)
    .fetch_optional(&mut *tx)
    .await?;

    let next_wake_info = if let Some(nr) = next_row {
        let next_deliv_id: Uuid = nr.try_get("id")?;
        let next_bot_id: Uuid = nr.try_get("bot_id")?;
        let next_ordinal: i32 = nr.try_get("ordinal")?;

        sqlx::query(
            "UPDATE channel_deliveries SET status = 'queued', updated_at = now() WHERE id = $1",
        )
        .bind(next_deliv_id)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE channel_rounds SET current_ordinal = $2, status = 'running', updated_at = now() WHERE id = $1",
        )
        .bind(round_id)
        .bind(next_ordinal)
        .execute(&mut *tx)
        .await?;

        Some((next_deliv_id, next_bot_id))
    } else {
        // No more pending deliveries; if no active queued/processing remain, complete the round
        let any_active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM channel_deliveries WHERE round_id = $1 AND status IN ('pending', 'queued', 'processing'))",
        )
        .bind(round_id)
        .fetch_one(&mut *tx)
        .await?;

        if !any_active {
            sqlx::query(
                "UPDATE channel_rounds SET status = 'completed', completed_at = now(), updated_at = now() WHERE id = $1 AND status IN ('queued', 'running')",
            )
            .bind(round_id)
            .execute(&mut *tx)
            .await?;

            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::CHANNEL_ROUND_COMPLETED.to_owned(),
                    entity_id: Some(round_id.to_string()),
                    payload: json!({ "roundId": round_id }),
                },
            )
            .await?;
        }
        None
    };

    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::CHANNEL_DELIVERY_COMPLETED.to_owned(),
            entity_id: Some(delivery_id.to_string()),
            payload: json!({
                "deliveryId": delivery_id,
                "roundId": round_id,
                "botId": bot_id,
                "status": terminal_status,
                "error": error_reason,
                "advancedToNextDeliveryId": next_wake_info.map(|(id, _)| id),
            }),
        },
    )
    .await?;

    tx.commit().await?;
    state.wakeup.notify();

    if let Some((next_deliv_id, next_bot_id)) = next_wake_info {
        let queue = JobQueueRepo::new(state.pool.clone());
        let mut job = EnqueueJob::new(
            JobQueueName::BotWake,
            json!({
                "botId": next_bot_id,
                "roundId": round_id,
                "deliveryId": next_deliv_id,
                "reason": "group_relay_advance",
            }),
        );
        job.dedupe_key = Some(format!("delivery-wake:{next_deliv_id}"));
        let _ = queue.enqueue(&job).await;
    }

    Ok(())
}
