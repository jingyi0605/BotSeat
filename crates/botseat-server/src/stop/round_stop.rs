//! Group-chat "Stop All" (`POST /api/v0/channels/:id/round/stop`):
//! - Only targets non-routine active `running` root chains (preserving routine chains & pure `queued` messages).
//! - Validates optional `expectedRunIds` (up to 64) to prevent late stop requests from killing new rounds (`stale: true`).
//! - Writes irreversible DB fence + `channel.round.stopped` BEFORE fanning out per-computer `turnCancel` and subagent stops.
//! - On partial transport failure returns retryable `503 round_stop_incomplete`; retries catch up via last 24h / 20 `channel.round.stopped` events.

use std::collections::HashSet;

use botseat_core::event_topics;
use botseat_core::models::NewEvent;
use botseat_db::{EventLogRepo, Spec010PluginRepo};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::computer_client::TurnCancelOutcome;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::stop::{
    compute_background_work_pending, resolve_computer_target, stop_subagents_recursive,
    suppress_background_shells_in_tx,
};

const MAX_EXPECTED_RUN_IDS: usize = 64;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopChannelRoundRequest {
    #[serde(default)]
    pub expected_run_ids: Option<Vec<Uuid>>,
}

/// `POST /api/v0/channels/:id/round/stop`
pub async fn stop_channel_round(
    state: &AppState,
    channel_id: Uuid,
    req: StopChannelRoundRequest,
) -> ApiResult<Value> {
    if let Some(ref expected) = req.expected_run_ids
        && expected.len() > MAX_EXPECTED_RUN_IDS
    {
        return Err(ApiError::bad_request(
            "invalid_request",
            "expectedRunIds must contain at most 64 items",
        ));
    }

    // Verify channel is a non-archived group
    let channel_row = sqlx::query("SELECT kind, archived_at FROM channels WHERE id = $1")
        .bind(channel_id)
        .fetch_optional(&state.pool)
        .await?;

    let is_active_group = channel_row.as_ref().is_some_and(|r| {
        let kind: String = r.try_get("kind").unwrap_or_default();
        let archived: Option<chrono::DateTime<chrono::Utc>> =
            r.try_get("archived_at").unwrap_or(None);
        kind == "group" && archived.is_none()
    });
    if !is_active_group {
        return Err(ApiError::not_found(
            "group_not_found",
            "Active group channel not found",
        ));
    }

    // Find active `running` rounds whose trigger/root message is NOT a routine execution
    let running_rounds = sqlx::query(
        r#"
        SELECT cr.id, cr.trigger_message_id, cr.root_message_id
        FROM channel_rounds cr
        WHERE cr.channel_id = $1
          AND cr.status = 'running'
          AND (COALESCE(cardinality($2::uuid[]), 0) = 0 OR EXISTS (
              SELECT 1 FROM channel_deliveries seen
              JOIN channel_rounds source ON source.id = seen.round_id
              WHERE seen.run_id = ANY($2)
                AND source.channel_id = cr.channel_id
                AND source.status = 'running'
                AND COALESCE(source.root_message_id, source.trigger_message_id)
                    = COALESCE(cr.root_message_id, cr.trigger_message_id)
          ))
          AND NOT EXISTS (
              SELECT 1 FROM routine_executions re
              WHERE re.channel_message_id = cr.trigger_message_id
                 OR (cr.root_message_id IS NOT NULL AND re.channel_message_id = cr.root_message_id)
          )
        ORDER BY cr.created_at ASC
        "#,
    )
    .bind(channel_id)
    .bind(req.expected_run_ids.as_deref())
    .fetch_all(&state.pool)
    .await?;

    let running_round_ids: Vec<Uuid> = running_rounds
        .iter()
        .filter_map(|r| r.try_get::<Uuid, _>("id").ok())
        .collect();

    // Block new delivery claims while identifying and fencing the member runs.
    let mut tx = state.pool.begin().await?;
    sqlx::query("SELECT id FROM channel_deliveries WHERE round_id = ANY($1) ORDER BY round_id, ordinal FOR UPDATE")
        .bind(&running_round_ids)
        .execute(&mut *tx)
        .await?;

    // Collect all member runs belonging to those running rounds
    let member_runs: Vec<(Uuid, Uuid, Option<Uuid>, String)> = if running_round_ids.is_empty() {
        Vec::new()
    } else {
        let rows = sqlx::query(
            r#"
            SELECT r.id, r.bot_id, r.target_computer_id, r.status
            FROM runs r
            INNER JOIN channel_deliveries cd ON cd.run_id = r.id
            WHERE cd.round_id = ANY($1) FOR UPDATE OF r
            "#,
        )
        .bind(&running_round_ids)
        .fetch_all(&mut *tx)
        .await?;

        rows.into_iter()
            .filter_map(|r| {
                Some((
                    r.try_get("id").ok()?,
                    r.try_get("bot_id").ok()?,
                    r.try_get("target_computer_id").ok()?,
                    r.try_get("status").ok()?,
                ))
            })
            .collect()
    };

    let current_run_set: HashSet<Uuid> = member_runs.iter().map(|(id, _, _, _)| *id).collect();

    // Check `expectedRunIds` intersection guard against late stop arriving during a newer round
    if let Some(ref expected) = req.expected_run_ids
        && !expected.is_empty()
    {
        let intersects = expected.iter().any(|id| current_run_set.contains(id));
        if !intersects {
            // Do NOT fence the new round! Only catch up any incomplete past stops matching expectedRunIds.
            tx.rollback().await?;
            let catchup_runs =
                catch_up_recent_stopped_rounds(state, channel_id, Some(expected)).await?;
            let bg = compute_background_work_pending(&state.pool, &catchup_runs).await?;
            return Ok(json!({
                "ok": true,
                "stoppedRunIds": [],
                "backgroundWorkPending": bg,
                "stale": true,
            }));
        }
    }

    // If no active running non-routine rounds exist, still run catch-up for recent stopped rounds (503 retry path)
    if running_round_ids.is_empty() {
        tx.rollback().await?;
        let catchup_runs =
            catch_up_recent_stopped_rounds(state, channel_id, req.expected_run_ids.as_deref())
                .await?;
        let bg = compute_background_work_pending(&state.pool, &catchup_runs).await?;
        return Ok(json!({
            "ok": true,
            "stoppedRunIds": catchup_runs,
            "backgroundWorkPending": bg,
        }));
    }

    let primary_round_id = running_round_ids[0];
    let stopped_run_ids: Vec<Uuid> = member_runs
        .iter()
        .filter(|(_, _, _, st)| matches!(st.as_str(), "queued" | "running"))
        .map(|(id, _, _, _)| *id)
        .collect();
    let member_run_ids: Vec<Uuid> = member_runs.iter().map(|(id, _, _, _)| *id).collect();

    // Step 1: Write irreversible stop fence in a single DB transaction
    {
        sqlx::query(
            r#"
            UPDATE channel_deliveries
            SET status = 'skipped',
                completed_at = COALESCE(completed_at, now()),
                updated_at = now()
            WHERE round_id = ANY($1)
              AND status IN ('pending', 'queued', 'processing')
            "#,
        )
        .bind(&running_round_ids)
        .execute(&mut *tx)
        .await?;

        if !stopped_run_ids.is_empty() {
            sqlx::query(
                r#"
                UPDATE runs
                SET status = 'cancelled', error = 'cancelled_by_user',
                    completed_at = COALESCE(completed_at, now()),
                    updated_at = now()
                WHERE id = ANY($1)
                  AND status IN ('queued', 'running')
                "#,
            )
            .bind(&stopped_run_ids)
            .execute(&mut *tx)
            .await?;

            let run_id_strs: Vec<String> = stopped_run_ids.iter().map(Uuid::to_string).collect();
            sqlx::query(
                r#"
                UPDATE job_queue
                SET status = 'cancelled',
                    lease_token = NULL,
                    locked_by = NULL,
                    lease_expires_at = NULL,
                    updated_at = now()
                WHERE status IN ('queued', 'running')
                  AND payload->>'runId' = ANY($1)
                "#,
            )
            .bind(&run_id_strs)
            .execute(&mut *tx)
            .await?;

            sqlx::query("DELETE FROM bot_run_leases WHERE run_id = ANY($1)")
                .bind(&stopped_run_ids)
                .execute(&mut *tx)
                .await?;

            Spec010PluginRepo::revoke_credential_approvals_for_runs_in_tx(
                &mut tx,
                &stopped_run_ids,
                "round_stopped",
            )
            .await?;
        }

        suppress_background_shells_in_tx(&mut tx, &member_run_ids, None, false).await?;

        sqlx::query(
            r#"
            UPDATE channel_rounds
            SET status = 'completed',
                completed_at = COALESCE(completed_at, now()),
                updated_at = now()
            WHERE id = ANY($1)
            "#,
        )
        .bind(&running_round_ids)
        .execute(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::CHANNEL_ROUND_STOPPED.to_owned(),
                entity_id: Some(channel_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "roundId": primary_round_id,
                    "stoppedRunIds": stopped_run_ids,
                    "memberRunIds": member_run_ids,
                }),
            },
        )
        .await?;

        tx.commit().await?;
        for (run_id, bot_id, _, _) in &member_runs {
            if stopped_run_ids.contains(run_id) {
                state.plugins.purge_run_leases(*bot_id, Some(*run_id));
            }
        }
        state.wakeup.notify();
    }

    // Step 2: Fan out `turnCancel` per member computer AND stop subagents of ALL members (including completed ones)
    if let Err(err) = fanout_cancel_runs_and_subagents(state, &member_runs).await {
        return Err(ApiError::unavailable(
            "round_stop_incomplete",
            format!(
                "Some member turns could not be stopped on their computer. Try Stop again. ({err})"
            ),
        )
        .with_details(json!({ "channelId": channel_id })));
    }

    let bg = compute_background_work_pending(&state.pool, &member_run_ids).await?;
    Ok(json!({
        "ok": true,
        "stoppedRunIds": stopped_run_ids,
        "backgroundWorkPending": bg,
    }))
}

async fn fanout_cancel_runs_and_subagents(
    state: &AppState,
    runs: &[(Uuid, Uuid, Option<Uuid>, String)],
) -> Result<(), String> {
    let mut first_err: Option<String> = None;
    let mut all_run_ids = Vec::with_capacity(runs.len());

    for (run_id, bot_id, target_comp, orig_status) in runs {
        all_run_ids.push(*run_id);
        if let Some(target) = resolve_computer_target(state, *target_comp, *bot_id).await {
            if matches!(orig_status.as_str(), "queued" | "running" | "cancelled")
                && let TurnCancelOutcome::TransportError(err) = state
                    .computer
                    .cancel_turn_with_auth(
                        &target.base_url,
                        target.control_token.as_deref(),
                        target.control_epoch,
                        *run_id,
                    )
                    .await
                && first_err.is_none()
            {
                first_err = Some(err);
            }
            let _ = state
                .computer
                .stop_background_shells_with_auth(
                    &target.base_url,
                    target.control_token.as_deref(),
                    target.control_epoch,
                    *bot_id,
                    &[*run_id],
                )
                .await;
        }
    }

    if let Err(err) = stop_subagents_recursive(state, &all_run_ids).await
        && first_err.is_none()
    {
        first_err = Some(err);
    }

    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Inspect up to 20 `channel.round.stopped` events for `channel_id` within the last 24 hours
/// and re-issue `turnCancel` + subagent stop for matching runs (supports retrying after `503`).
async fn catch_up_recent_stopped_rounds(
    state: &AppState,
    channel_id: Uuid,
    expected_filter: Option<&[Uuid]>,
) -> ApiResult<Vec<Uuid>> {
    let rows = sqlx::query(
        r#"
        SELECT payload
        FROM events
        WHERE topic = $1
          AND entity_id = $2
          AND created_at >= now() - interval '24 hours'
        ORDER BY sequence DESC
        LIMIT 20
        "#,
    )
    .bind(event_topics::CHANNEL_ROUND_STOPPED)
    .bind(channel_id.to_string())
    .fetch_all(&state.pool)
    .await?;

    let mut candidate_run_ids: Vec<Uuid> = Vec::new();
    let expected_set: Option<HashSet<Uuid>> = expected_filter
        .filter(|s| !s.is_empty())
        .map(|s| s.iter().copied().collect());

    for r in rows {
        let payload: Value = r.try_get("payload")?;
        let mut ev_runs = Vec::new();
        for key in ["stoppedRunIds", "memberRunIds"] {
            if let Some(arr) = payload.get(key).and_then(Value::as_array) {
                for item in arr {
                    if let Some(id) = item.as_str().and_then(|s| Uuid::parse_str(s).ok()) {
                        ev_runs.push(id);
                    }
                }
            }
        }
        if let Some(ref exp) = expected_set
            && !ev_runs.iter().any(|id| exp.contains(id))
        {
            continue;
        }
        candidate_run_ids.extend(ev_runs);
    }

    candidate_run_ids.sort();
    candidate_run_ids.dedup();
    if candidate_run_ids.is_empty() {
        return Ok(Vec::new());
    }

    let run_rows =
        sqlx::query("SELECT id, bot_id, target_computer_id, status FROM runs WHERE id = ANY($1)")
            .bind(&candidate_run_ids)
            .fetch_all(&state.pool)
            .await?;

    let runs: Vec<(Uuid, Uuid, Option<Uuid>, String)> = run_rows
        .into_iter()
        .filter_map(|r| {
            Some((
                r.try_get("id").ok()?,
                r.try_get("bot_id").ok()?,
                r.try_get("target_computer_id").ok()?,
                r.try_get("status").ok()?,
            ))
        })
        .collect();

    if let Err(err) = fanout_cancel_runs_and_subagents(state, &runs).await {
        return Err(ApiError::unavailable(
            "round_stop_incomplete",
            format!("Retry round stop incomplete: {err}"),
        )
        .with_details(json!({ "channelId": channel_id })));
    }

    Ok(candidate_run_ids)
}
