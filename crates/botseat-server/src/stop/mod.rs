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
use botseat_db::{EventLogRepo, Spec010PluginRepo};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::computer_client::TurnCancelOutcome;
use crate::error::ApiResult;
use crate::state::AppState;

/// Resolved control-plane target for a computer (supports remote & dedicated computers
/// with distinct encrypted control tokens and monotonic control epochs).
#[derive(Debug, Clone)]
pub struct ComputerTarget {
    pub base_url: String,
    pub control_token: Option<String>,
    pub control_epoch: Option<i64>,
}

fn decrypt_computer_token(auth_secret: &[u8], enc: Option<&[u8]>) -> Option<String> {
    let bytes = enc.filter(|b| !b.is_empty())?;
    let plain = botseat_db::decrypt_secret(auth_secret, bytes).ok()?;
    String::from_utf8(plain)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Resolve the target computer endpoint and per-computer credentials for a given run
/// (`run.target_computer_id` -> `bot.target_computer_id` -> `config.computer_base_url` -> default row).
pub async fn resolve_computer_target(
    state: &AppState,
    run_computer_id: Option<Uuid>,
    bot_id: Uuid,
) -> Option<ComputerTarget> {
    if let Some(cid) = run_computer_id
        && let Ok(Some(row)) = sqlx::query(
            "SELECT base_url, control_token_enc, control_epoch FROM computers WHERE id = $1",
        )
        .bind(cid)
        .fetch_optional(&state.pool)
        .await
    {
        let base_url: String = row.try_get("base_url").ok()?;
        let enc: Option<Vec<u8>> = row.try_get("control_token_enc").ok().flatten();
        let control_epoch: Option<i64> = row.try_get("control_epoch").ok();
        let control_token = decrypt_computer_token(&state.config.auth_secret, enc.as_deref())
            .or_else(|| state.config.computer_control_token.clone());
        return Some(ComputerTarget {
            base_url,
            control_token,
            control_epoch,
        });
    }

    // Bots configured without a cloud computer never fall back to a default host.
    if let Ok(Some(mode)) =
        sqlx::query_scalar::<_, String>("SELECT environment_mode FROM bots WHERE id = $1")
            .bind(bot_id)
            .fetch_optional(&state.pool)
            .await
        && mode == "headless_only"
    {
        return None;
    }

    if let Ok(Some(row)) = sqlx::query(
        r#"
        SELECT c.base_url, c.control_token_enc, c.control_epoch
        FROM bots b
        INNER JOIN computers c ON c.id = b.target_computer_id
        WHERE b.id = $1
        "#,
    )
    .bind(bot_id)
    .fetch_optional(&state.pool)
    .await
    {
        let base_url: String = row.try_get("base_url").ok()?;
        let enc: Option<Vec<u8>> = row.try_get("control_token_enc").ok().flatten();
        let control_epoch: Option<i64> = row.try_get("control_epoch").ok();
        let control_token = decrypt_computer_token(&state.config.auth_secret, enc.as_deref())
            .or_else(|| state.config.computer_control_token.clone());
        return Some(ComputerTarget {
            base_url,
            control_token,
            control_epoch,
        });
    }

    if let Ok(Some(row)) = sqlx::query(
        r#"
        SELECT c.base_url, c.control_token_enc, c.control_epoch
        FROM bots b
        INNER JOIN computers c ON c.owner_user_id = b.owner_user_id AND c.role = 'default'
        WHERE b.id = $1
        ORDER BY c.updated_at DESC
        LIMIT 1
        "#,
    )
    .bind(bot_id)
    .fetch_optional(&state.pool)
    .await
    {
        let base_url: String = row.try_get("base_url").ok()?;
        let enc: Option<Vec<u8>> = row.try_get("control_token_enc").ok().flatten();
        let control_epoch: Option<i64> = row.try_get("control_epoch").ok();
        let control_token = decrypt_computer_token(&state.config.auth_secret, enc.as_deref())
            .or_else(|| state.config.computer_control_token.clone());
        return Some(ComputerTarget {
            base_url,
            control_token,
            control_epoch,
        });
    }

    let owner_user_id: Option<String> =
        sqlx::query_scalar("SELECT owner_user_id FROM bots WHERE id = $1")
            .bind(bot_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
    let env_fallback_dismissed = !state.config.is_enterprise()
        && match owner_user_id.as_deref() {
            Some(owner) => botseat_db::ComputersRepo::new(state.pool.clone())
                .is_default_auto_seed_dismissed(owner)
                .await
                .unwrap_or(false),
            None => false,
        };

    if !env_fallback_dismissed && let Some(url) = &state.config.computer_base_url {
        return Some(ComputerTarget {
            base_url: url.clone(),
            control_token: state.config.computer_control_token.clone(),
            control_epoch: None,
        });
    }

    if let Ok(Some(row)) = sqlx::query(
        "SELECT base_url, control_token_enc, control_epoch FROM computers WHERE role = 'default' ORDER BY updated_at DESC LIMIT 1",
    )
    .fetch_optional(&state.pool)
    .await
    {
        let base_url: String = row.try_get("base_url").ok()?;
        let enc: Option<Vec<u8>> = row.try_get("control_token_enc").ok().flatten();
        let control_epoch: Option<i64> = row.try_get("control_epoch").ok();
        let control_token = decrypt_computer_token(&state.config.auth_secret, enc.as_deref())
            .or_else(|| state.config.computer_control_token.clone());
        return Some(ComputerTarget {
            base_url,
            control_token,
            control_epoch,
        });
    }

    None
}

/// Resolve the target computer base URL for a given run (`run.target_computer_id` ->
/// `bot.target_computer_id` -> `config.computer_base_url` -> default computer row).
pub async fn resolve_computer_base_url(
    state: &AppState,
    run_computer_id: Option<Uuid>,
    bot_id: Uuid,
) -> Option<String> {
    resolve_computer_target(state, run_computer_id, bot_id)
        .await
        .map(|t| t.base_url)
}

/// Suppress quiet revivals for stopped runs (or a full bot stop) atomically inside a DB transaction:
/// - Marks matching running background shell `run_items` with `revivalSuppressed: true, stoppedByUser: true`
///   (and sets `status = 'cancelled'` + clears `runs.background_work_pending` when `mark_items_cancelled` is true).
/// - Cancels any queued/running `shell_completion` wake jobs in `job_queue` linked to those runs/bot.
pub async fn suppress_background_shells_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run_ids: &[Uuid],
    bot_id_for_full_stop: Option<Uuid>,
    mark_items_cancelled: bool,
) -> Result<(), sqlx::Error> {
    if !run_ids.is_empty() {
        if mark_items_cancelled {
            sqlx::query(
                r#"
                UPDATE run_items
                SET status = 'cancelled',
                    payload = COALESCE(payload, '{}'::jsonb) || '{"revivalSuppressed": true, "stoppedByUser": true}'::jsonb,
                    updated_at = now()
                WHERE run_id = ANY($1)
                  AND kind IN ('command', 'tool')
                  AND status IN ('queued', 'running')
                  AND (
                      COALESCE((payload->>'background')::boolean, false) = true
                      OR payload ? 'shellId'
                  )
                "#,
            )
            .bind(run_ids)
            .execute(&mut **tx)
            .await?;

            sqlx::query(
                "UPDATE runs SET background_work_pending = false, updated_at = now() WHERE id = ANY($1)",
            )
            .bind(run_ids)
            .execute(&mut **tx)
            .await?;
        } else {
            sqlx::query(
                r#"
                UPDATE run_items
                SET payload = COALESCE(payload, '{}'::jsonb) || '{"revivalSuppressed": true, "stoppedByUser": true}'::jsonb,
                    updated_at = now()
                WHERE run_id = ANY($1)
                  AND kind IN ('command', 'tool')
                  AND status IN ('queued', 'running')
                  AND (
                      COALESCE((payload->>'background')::boolean, false) = true
                      OR payload ? 'shellId'
                  )
                "#,
            )
            .bind(run_ids)
            .execute(&mut **tx)
            .await?;
        }

        let run_id_strs: Vec<String> = run_ids.iter().map(Uuid::to_string).collect();
        sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'cancelled',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                updated_at = now()
            WHERE queue_name = 'bot-wake'
              AND status IN ('queued', 'running')
              AND (
                  payload->>'sourceRunId' = ANY($1)
                  OR payload->>'runId' = ANY($1)
              )
            "#,
        )
        .bind(&run_id_strs)
        .execute(&mut **tx)
        .await?;
    }

    if let Some(bot_id) = bot_id_for_full_stop {
        sqlx::query(
            r#"
            UPDATE run_items ri
            SET status = 'cancelled',
                payload = COALESCE(ri.payload, '{}'::jsonb) || '{"revivalSuppressed": true, "stoppedByUser": true}'::jsonb,
                updated_at = now()
            FROM runs r
            WHERE ri.run_id = r.id
              AND r.bot_id = $1
              AND ri.kind IN ('command', 'tool')
              AND ri.status IN ('queued', 'running')
              AND (
                  COALESCE((ri.payload->>'background')::boolean, false) = true
                  OR ri.payload ? 'shellId'
              )
            "#,
        )
        .bind(bot_id)
        .execute(&mut **tx)
        .await?;

        sqlx::query(
            "UPDATE runs SET background_work_pending = false, updated_at = now() WHERE bot_id = $1 AND background_work_pending = true",
        )
        .bind(bot_id)
        .execute(&mut **tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE job_queue
            SET status = 'cancelled',
                lease_token = NULL,
                locked_by = NULL,
                lease_expires_at = NULL,
                updated_at = now()
            WHERE queue_name = 'bot-wake'
              AND status IN ('queued', 'running')
              AND payload->>'kind' = 'shell_completion'
              AND payload->>'botId' = $1
            "#,
        )
        .bind(bot_id.to_string())
        .execute(&mut **tx)
        .await?;
    }

    Ok(())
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
    stop_subagents_recursive_filtered(state, root_run_ids, true).await
}

/// Stop ONLY internal non-delegated subagents (`task_id IS NULL`) spawned under `root_run_ids`,
/// preserving already-delegated durable user tasks (`bot_tasks`) when an ordinary foreground Stop
/// is clicked (`Spec 023` §2.3.2 & §7.5).
pub async fn stop_non_delegated_subagents_recursive(
    state: &AppState,
    root_run_ids: &[Uuid],
) -> Result<Vec<Uuid>, String> {
    stop_subagents_recursive_filtered(state, root_run_ids, false).await
}

/// Stop an explicit set of target subagents and ONLY their own descendants (matching descendants
/// by each target's own `current_run_id`, NEVER by a sibling-shared `parent_run_id`).
/// Also fences any linked `bot_tasks`, cancels queued jobs, expires pending approvals, releases
/// subagent leases, and dispatches remote `turnCancel` + `stop_background_shells`.
pub async fn stop_specific_subagents(
    state: &AppState,
    target_subagent_ids: &[Uuid],
    reason: &str,
) -> Result<Vec<Uuid>, String> {
    if target_subagent_ids.is_empty() {
        return Ok(Vec::new());
    }

    let rows = sqlx::query(
        r#"
        SELECT id, parent_bot_id, current_run_id, status, task_id
        FROM subagents
        WHERE id = ANY($1)
          AND (
              status IN ('queued', 'running', 'waiting')
              OR COALESCE((result->>'cancelTransportPending')::boolean, false) = true
          )
        "#,
    )
    .bind(target_subagent_ids)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| e.to_string())?;

    let mut stopped_ids = Vec::new();
    let mut descendant_run_roots = Vec::new();
    let mut transport_failure: Option<String> = None;

    for r in rows {
        let sub_id: Uuid = r.try_get("id").map_err(|e| e.to_string())?;
        let parent_bot_id: Uuid = r.try_get("parent_bot_id").map_err(|e| e.to_string())?;
        let current_run_id: Option<Uuid> =
            r.try_get("current_run_id").map_err(|e| e.to_string())?;
        let current_status: String = r.try_get("status").map_err(|e| e.to_string())?;
        let task_id: Option<Uuid> = r.try_get("task_id").map_err(|e| e.to_string())?;

        if matches!(current_status.as_str(), "queued" | "running" | "waiting") {
            let mut tx = state.pool.begin().await.map_err(|e| e.to_string())?;
            sqlx::query(
                r#"
                UPDATE subagents
                SET status = 'stopped',
                    error = COALESCE(error, $2),
                    result = jsonb_set(COALESCE(result, '{}'::jsonb), '{cancelTransportPending}', 'true'::jsonb),
                    updated_at = now()
                WHERE id = $1 AND status IN ('queued', 'running', 'waiting')
                "#,
            )
            .bind(sub_id)
            .bind(reason)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

            if let Some(tid) = task_id {
                let task_row = sqlx::query(
                    r#"
                    UPDATE bot_tasks
                    SET status = 'cancelled',
                        generation = generation + 1,
                        last_error = COALESCE(last_error, $2),
                        completed_at = COALESCE(completed_at, now()),
                        updated_at = now()
                    WHERE id = $1 AND status <> 'cancelled'
                    RETURNING id, bot_id, origin_channel_id, generation, ownership_epoch
                    "#,
                )
                .bind(tid)
                .bind(reason)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
                if let Some(tr) = task_row {
                    EventLogRepo::append_in_tx(
                        &mut tx,
                        &NewEvent {
                            topic: event_topics::BOT_TASK_UPDATED.to_owned(),
                            entity_id: Some(tid.to_string()),
                            payload: json!({
                                "botId": tr.try_get::<Uuid, _>("bot_id").map_err(|e| e.to_string())?,
                                "taskId": tid,
                                "originChannelId": tr.try_get::<Uuid, _>("origin_channel_id").map_err(|e| e.to_string())?,
                                "generation": tr.try_get::<i64, _>("generation").map_err(|e| e.to_string())?,
                                "status": "cancelled",
                                "ownershipEpoch": tr.try_get::<i32, _>("ownership_epoch").map_err(|e| e.to_string())?,
                            }),
                        },
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                }
            }

            if let Some(child_run_id) = current_run_id {
                sqlx::query(
                    r#"
                    UPDATE runs
                    SET status = 'cancelled',
                        error = COALESCE(error, $2),
                        result_summary = jsonb_set(COALESCE(result_summary, '{}'::jsonb), '{cancelTransportPending}', 'true'::jsonb),
                        completed_at = COALESCE(completed_at, now()),
                        updated_at = now()
                    WHERE id = $1 AND status IN ('queued', 'running')
                    "#,
                )
                .bind(child_run_id)
                .bind(reason)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;

                suppress_background_shells_in_tx(&mut tx, &[child_run_id], None, true)
                    .await
                    .map_err(|e| e.to_string())?;
                Spec010PluginRepo::revoke_credential_approvals_for_runs_in_tx(
                    &mut tx,
                    &[child_run_id],
                    reason,
                )
                .await
                .map_err(|e| e.to_string())?;
            }

            // Release subagent lease, cancel queued wakes, expire pending task/subagent approvals
            let scope_key = botseat_core::group::BotLeaseScope::Subagent(sub_id).as_scope_key();
            sqlx::query("DELETE FROM bot_run_leases WHERE bot_id = $1 AND scope = $2")
                .bind(parent_bot_id)
                .bind(&scope_key)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(child_run_id) = current_run_id {
                sqlx::query("DELETE FROM bot_run_leases WHERE run_id = $1")
                    .bind(child_run_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            sqlx::query(
                r#"
                UPDATE job_queue
                SET status = 'cancelled',
                    lease_token = NULL,
                    locked_by = NULL,
                    lease_expires_at = NULL,
                    updated_at = now()
                WHERE status IN ('queued', 'running')
                  AND (
                      payload->>'subagentId' = $1
                      OR ($2::text IS NOT NULL AND payload->>'taskId' = $2)
                      OR ($3::text IS NOT NULL AND payload->>'runId' = $3)
                  )
                "#,
            )
            .bind(sub_id.to_string())
            .bind(task_id.map(|id| id.to_string()))
            .bind(current_run_id.map(|id| id.to_string()))
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            sqlx::query(
                r#"
                UPDATE approval_requests
                SET status = 'expired',
                    updated_at = now()
                WHERE status IN ('verification_pending', 'approval_pending', 'pending', 'approved')
                  AND consumed_at IS NULL
                  AND (
                      request_payload->>'subagentId' = $1
                      OR ($2::text IS NOT NULL AND request_payload->>'taskId' = $2)
                      OR ($3::uuid IS NOT NULL AND run_id = $3)
                  )
                "#,
            )
            .bind(sub_id.to_string())
            .bind(task_id.map(|id| id.to_string()))
            .bind(current_run_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::SUBAGENT_STOPPED.to_owned(),
                    entity_id: Some(sub_id.to_string()),
                    payload: json!({
                        "subagentId": sub_id,
                        "taskId": task_id,
                        "currentRunId": current_run_id,
                        "reason": reason,
                    }),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
            tx.commit().await.map_err(|e| e.to_string())?;
            if let Some(child_run_id) = current_run_id {
                state
                    .plugins
                    .purge_run_leases(parent_bot_id, Some(child_run_id));
            }
            state.wakeup.notify();
        }

        stopped_ids.push(sub_id);

        let mut sub_transport_ok = true;
        if let Some(child_run_id) = current_run_id {
            descendant_run_roots.push(child_run_id);
            let target_comp: Option<Uuid> =
                sqlx::query_scalar("SELECT target_computer_id FROM runs WHERE id = $1")
                    .bind(child_run_id)
                    .fetch_optional(&state.pool)
                    .await
                    .ok()
                    .flatten();
            if let Some(target) = resolve_computer_target(state, target_comp, parent_bot_id).await {
                match state
                    .computer
                    .cancel_turn_with_auth(
                        &target.base_url,
                        target.control_token.as_deref(),
                        target.control_epoch,
                        child_run_id,
                    )
                    .await
                {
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
                let _ = state
                    .computer
                    .stop_background_shells_with_auth(
                        &target.base_url,
                        target.control_token.as_deref(),
                        target.control_epoch,
                        parent_bot_id,
                        &[child_run_id],
                    )
                    .await;
            } else {
                let _ = clear_run_cancel_pending(&state.pool, child_run_id).await;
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

    if !descendant_run_roots.is_empty() {
        match stop_subagents_recursive(state, &descendant_run_roots).await {
            Ok(desc) => stopped_ids.extend(desc),
            Err(err) => {
                if transport_failure.is_none() {
                    transport_failure = Some(err);
                }
            }
        }
    }

    if let Some(err) = transport_failure {
        return Err(err);
    }
    Ok(stopped_ids)
}

async fn stop_subagents_recursive_filtered(
    state: &AppState,
    root_run_ids: &[Uuid],
    include_delegated_tasks: bool,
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
              AND ($2::bool OR task_id IS NULL)
              AND (
                  status IN ('queued', 'running', 'waiting')
                  OR COALESCE((result->>'cancelTransportPending')::boolean, false) = true
              )
            "#,
        )
        .bind(&frontier)
        .bind(include_delegated_tasks)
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

                    suppress_background_shells_in_tx(&mut tx, &[child_run_id], None, true)
                        .await
                        .map_err(|e| e.to_string())?;

                    Spec010PluginRepo::revoke_credential_approvals_for_runs_in_tx(
                        &mut tx,
                        &[child_run_id],
                        "subagent_stopped",
                    )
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
                if let Some(child_run_id) = current_run_id {
                    state
                        .plugins
                        .purge_run_leases(parent_bot_id, Some(child_run_id));
                }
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
                if let Some(target) =
                    resolve_computer_target(state, target_comp, parent_bot_id).await
                {
                    match state
                        .computer
                        .cancel_turn_with_auth(
                            &target.base_url,
                            target.control_token.as_deref(),
                            target.control_epoch,
                            child_run_id,
                        )
                        .await
                    {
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
                    let _ = state
                        .computer
                        .stop_background_shells_with_auth(
                            &target.base_url,
                            target.control_token.as_deref(),
                            target.control_epoch,
                            parent_bot_id,
                            &[child_run_id],
                        )
                        .await;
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
