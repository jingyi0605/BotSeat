//! Immediate conversation stop coordination (`FP-024`):
//! branch stop, single run cancel with undispatched fence + group relay handoff,
//! group round stop with `expectedRunIds` stale guard + `503` retry catch-up, and bot stop.

pub mod branch_stop;
pub mod round_stop;
pub mod routes;
pub mod run_cancel;

use std::collections::HashSet;

use botseat_core::event_topics;
use botseat_core::models::NewEvent;
use botseat_db::EventLogRepo;
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::computer_client::TurnCancelOutcome;
use crate::error::ApiResult;
use crate::state::AppState;

/// Resolve the target computer base URL for a given run (`run.target_computer_id` ->
/// `bot.target_computer_id` -> `config.computer_base_url` -> default computer row).
pub async fn resolve_computer_base_url(
    state: &AppState,
    run_computer_id: Option<Uuid>,
    bot_id: Uuid,
) -> Option<String> {
    if let Some(cid) = run_computer_id
        && let Ok(Some(url)) =
            sqlx::query_scalar::<_, String>("SELECT base_url FROM computers WHERE id = $1")
                .bind(cid)
                .fetch_optional(&state.pool)
                .await
    {
        return Some(url);
    }

    if let Ok(Some(url)) = sqlx::query_scalar::<_, String>(
        r#"
        SELECT c.base_url
        FROM bots b
        INNER JOIN computers c ON c.id = b.target_computer_id
        WHERE b.id = $1
        "#,
    )
    .bind(bot_id)
    .fetch_optional(&state.pool)
    .await
    {
        return Some(url);
    }

    if let Some(url) = &state.config.computer_base_url {
        return Some(url.clone());
    }

    sqlx::query_scalar::<_, String>(
        "SELECT base_url FROM computers WHERE role = 'default' ORDER BY updated_at DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
}

/// Derive `backgroundWorkPending` from `runs.background_work_pending` and active background
/// command/tool items in `run_items`.
pub async fn compute_background_work_pending(pool: &PgPool, run_ids: &[Uuid]) -> ApiResult<bool> {
    if run_ids.is_empty() {
        return Ok(false);
    }

    let flag_pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE id = ANY($1) AND background_work_pending = true)",
    )
    .bind(run_ids)
    .fetch_one(pool)
    .await?;

    if flag_pending {
        return Ok(true);
    }

    let item_pending: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS(
            SELECT 1
            FROM run_items
            WHERE run_id = ANY($1)
              AND kind IN ('command', 'tool')
              AND status IN ('queued', 'running')
              AND (
                  COALESCE((payload->>'background')::boolean, false) = true
                  OR payload ? 'shellId'
              )
        )
        "#,
    )
    .bind(run_ids)
    .fetch_one(pool)
    .await?;

    Ok(item_pending)
}

/// Recursively locate and stop all active subagents (or previously fenced subagents whose
/// remote `turnCancel` transport is still unconfirmed via `cancelTransportPending = true`)
/// descended from `root_run_ids`.
/// Returns `Err(msg)` if any downstream computer `turnCancel` fails with a transport error.
pub async fn stop_subagents_recursive(
    state: &AppState,
    root_run_ids: &[Uuid],
) -> Result<Vec<Uuid>, String> {
    if root_run_ids.is_empty() {
        return Ok(Vec::new());
    }

    let mut frontier: Vec<Uuid> = root_run_ids.to_vec();
    let mut visited_runs: HashSet<Uuid> = root_run_ids.iter().copied().collect();
    let mut stopped_subagent_ids: Vec<Uuid> = Vec::new();
    let mut transport_failure: Option<String> = None;

    while !frontier.is_empty() {
        let rows = sqlx::query(
            r#"
            SELECT id, parent_bot_id, current_run_id, status
            FROM subagents
            WHERE (parent_run_id = ANY($1) OR request_run_id = ANY($1))
              AND (
                  status IN ('queued', 'running', 'waiting')
                  OR COALESCE((result->>'cancelTransportPending')::boolean, false) = true
              )
            "#,
        )
        .bind(&frontier)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| e.to_string())?;

        frontier.clear();

        for r in rows {
            let sub_id: Uuid = r.try_get("id").map_err(|e| e.to_string())?;
            let parent_bot_id: Uuid = r.try_get("parent_bot_id").map_err(|e| e.to_string())?;
            let current_run_id: Option<Uuid> =
                r.try_get("current_run_id").map_err(|e| e.to_string())?;
            let current_status: String = r.try_get("status").map_err(|e| e.to_string())?;

            // Fence active subagent in DB and mark remote cancel transport pending until confirmed
            if matches!(current_status.as_str(), "queued" | "running" | "waiting") {
                let mut tx = state.pool.begin().await.map_err(|e| e.to_string())?;
                sqlx::query(
                    r#"
                    UPDATE subagents
                    SET status = 'stopped',
                        result = jsonb_set(COALESCE(result, '{}'::jsonb), '{cancelTransportPending}', 'true'::jsonb),
                        updated_at = now()
                    WHERE id = $1 AND status IN ('queued', 'running', 'waiting')
                    "#,
                )
                .bind(sub_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;

                if let Some(child_run_id) = current_run_id {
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
                    .bind(child_run_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
                }

                EventLogRepo::append_in_tx(
                    &mut tx,
                    &NewEvent {
                        topic: event_topics::SUBAGENT_STOPPED.to_owned(),
                        entity_id: Some(sub_id.to_string()),
                        payload: json!({
                            "subagentId": sub_id,
                            "currentRunId": current_run_id,
                        }),
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
                tx.commit().await.map_err(|e| e.to_string())?;
                state.wakeup.notify();
            }

            stopped_subagent_ids.push(sub_id);

            let mut sub_transport_ok = true;
            if let Some(child_run_id) = current_run_id {
                let target_comp: Option<Uuid> =
                    sqlx::query_scalar("SELECT target_computer_id FROM runs WHERE id = $1")
                        .bind(child_run_id)
                        .fetch_optional(&state.pool)
                        .await
                        .ok()
                        .flatten();
                if let Some(url) =
                    resolve_computer_base_url(state, target_comp, parent_bot_id).await
                {
                    match state.computer.cancel_turn(&url, child_run_id).await {
                        TurnCancelOutcome::TransportError(err) => {
                            sub_transport_ok = false;
                            if transport_failure.is_none() {
                                transport_failure = Some(err);
                            }
                        }
                        TurnCancelOutcome::Cancelled | TurnCancelOutcome::NotDispatched => {
                            let _ = clear_run_cancel_pending(&state.pool, child_run_id).await;
                        }
                    }
                } else {
                    let _ = clear_run_cancel_pending(&state.pool, child_run_id).await;
                }

                if visited_runs.insert(child_run_id) {
                    frontier.push(child_run_id);
                }
            }

            if sub_transport_ok {
                let _ = sqlx::query(
                    r#"
                    UPDATE subagents
                    SET result = jsonb_set(COALESCE(result, '{}'::jsonb), '{cancelTransportPending}', 'false'::jsonb),
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(sub_id)
                .execute(&state.pool)
                .await;
            }
        }
    }

    if let Some(err) = transport_failure {
        return Err(err);
    }
    Ok(stopped_subagent_ids)
}

/// Clear `cancelTransportPending` on a cancelled run once remote `turnCancel` has been confirmed.
pub async fn clear_run_cancel_pending(pool: &PgPool, run_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        UPDATE runs
        SET result_summary = jsonb_set(COALESCE(result_summary, '{}'::jsonb), '{cancelTransportPending}', 'false'::jsonb),
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    Ok(())
}
