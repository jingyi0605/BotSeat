//! Branch listing (`GET /api/v0/channels/:id/branches`), branch stop
//! (`POST /api/v0/channels/:id/branches/:bid/stop`), and bot stop (`POST /api/v0/bots/:id/stop`).

use botseat_core::event_topics;
use botseat_core::models::NewEvent;
use botseat_db::{EventLogRepo, Spec010PluginRepo};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::activity::panel::assert_bot_ownership;
use crate::auth::AuthContext;
use crate::computer_client::TurnCancelOutcome;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::stop::{
    clear_run_cancel_pending, resolve_computer_target, stop_subagents_recursive,
    suppress_background_shells_in_tx,
};

const BRANCHES_PAGE_SIZE: i64 = 40;

#[derive(Debug, Deserialize)]
pub struct ListBranchesQuery {
    pub archived: Option<bool>,
    pub before: Option<String>,
}

/// `GET /api/v0/channels/:id/branches?archived=true|false&before=<seq>` (40 per page for `bot_dm`).
pub async fn list_channel_branches(
    state: &AppState,
    channel_id: Uuid,
    query: &ListBranchesQuery,
) -> ApiResult<Value> {
    let kind: Option<String> = sqlx::query_scalar("SELECT kind FROM channels WHERE id = $1")
        .bind(channel_id)
        .fetch_optional(&state.pool)
        .await?;

    if !matches!(kind.as_deref(), Some("bot_dm" | "bot_side_chat")) {
        return Err(ApiError::not_found(
            "channel_not_found",
            "Bot DM channel not found",
        ));
    }

    let before_seq: Option<i64> = match query
        .before
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(s) => {
            if !s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ApiError::bad_request(
                    "invalid_cursor",
                    "Query parameter 'before' must be a non-negative integer",
                ));
            }
            Some(s.parse::<i64>().map_err(|_| {
                ApiError::bad_request("invalid_cursor", "Cursor 'before' out of range")
            })?)
        }
    };

    let want_archived = query.archived.unwrap_or(false);

    let rows = sqlx::query(
        r#"
        SELECT cm.id AS message_id,
               cm.sequence,
               cm.metadata->>'questionScopeId' AS scope_id,
               COALESCE(cm.metadata->>'branchTitle', LEFT(cm.content, 120)) AS title,
               cm.updated_at,
               EXISTS(
                   SELECT 1 FROM runs r
                   WHERE r.channel_id = cm.channel_id
                     AND r.user_message_id = cm.id
                     AND r.status IN ('queued', 'running')
               ) AS running
        FROM channel_messages cm
        WHERE cm.channel_id = $1
          AND cm.metadata->>'branched' = 'true'
          AND cm.metadata ? 'questionScopeId'
          AND COALESCE((cm.metadata->>'archived')::boolean, false) = $2
          AND ($3::bigint IS NULL OR cm.sequence < $3)
        ORDER BY cm.sequence DESC
        LIMIT $4
        "#,
    )
    .bind(channel_id)
    .bind(want_archived)
    .bind(before_seq)
    .bind(BRANCHES_PAGE_SIZE)
    .fetch_all(&state.pool)
    .await?;

    let branches: Vec<Value> = rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            Ok(json!({
                "id": r.try_get::<Option<String>, _>("scope_id")?,
                "messageId": r.try_get::<Uuid, _>("message_id")?,
                "title": r.try_get::<String, _>("title")?,
                "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at")?,
                "sequence": r.try_get::<i64, _>("sequence")?.to_string(),
                "running": r.try_get::<bool, _>("running")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    Ok(json!({ "branches": branches }))
}

/// `POST /api/v0/channels/:id/branches/:bid/stop`
pub async fn stop_channel_branch(
    state: &AppState,
    auth: &AuthContext,
    channel_id: Uuid,
    branch_scope_id: Uuid,
) -> ApiResult<Value> {
    let channel_kind: Option<String> =
        sqlx::query_scalar("SELECT kind FROM channels WHERE id = $1")
            .bind(channel_id)
            .fetch_optional(&state.pool)
            .await?;

    if !matches!(channel_kind.as_deref(), Some("bot_dm" | "bot_side_chat")) {
        return Err(ApiError::not_found(
            "channel_not_found",
            "Bot DM channel not found",
        ));
    }

    // Locate all runs tied to branched messages with `questionScopeId == branch_scope_id`
    let run_rows = sqlx::query(
        r#"
        SELECT r.id, r.bot_id, r.target_computer_id, r.status
        FROM runs r
        INNER JOIN channel_messages cm ON cm.id = r.user_message_id
        WHERE r.channel_id = $1
          AND cm.metadata->>'branched' = 'true'
          AND cm.metadata->>'questionScopeId' = $2
        "#,
    )
    .bind(channel_id)
    .bind(branch_scope_id.to_string())
    .fetch_all(&state.pool)
    .await?;

    if run_rows.is_empty() {
        return Ok(json!({ "ok": true }));
    }

    let mut runs = Vec::with_capacity(run_rows.len());
    for r in run_rows {
        let bot_id: Uuid = r.try_get("bot_id")?;
        assert_bot_ownership(state, auth, bot_id).await?;
        runs.push((
            r.try_get::<Uuid, _>("id")?,
            bot_id,
            r.try_get::<Option<Uuid>, _>("target_computer_id")?,
            r.try_get::<String, _>("status")?,
        ));
    }

    let run_ids: Vec<Uuid> = runs.iter().map(|(id, _, _, _)| *id).collect();

    // 1. Stop request_progress and fence active runs
    {
        let mut tx = state.pool.begin().await?;
        sqlx::query(
            r#"
            UPDATE runs
            SET status = CASE WHEN status IN ('queued', 'running') THEN 'cancelled' ELSE status END,
                request_next_check_at = NULL,
                completed_at = COALESCE(completed_at, now()),
                updated_at = now()
            WHERE id = ANY($1)
            "#,
        )
        .bind(&run_ids)
        .execute(&mut *tx)
        .await?;

        let run_id_strs: Vec<String> = run_ids.iter().map(Uuid::to_string).collect();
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

        suppress_background_shells_in_tx(&mut tx, &run_ids, None, true).await?;
        Spec010PluginRepo::revoke_credential_approvals_for_runs_in_tx(
            &mut tx,
            &run_ids,
            "branch_stopped",
        )
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::REQUEST_STOPPED.to_owned(),
                entity_id: Some(branch_scope_id.to_string()),
                payload: json!({
                    "channelId": channel_id,
                    "branchId": branch_scope_id,
                    "runIds": run_ids,
                }),
            },
        )
        .await?;
        tx.commit().await?;
        for (run_id, bot_id, _, _) in &runs {
            state.plugins.purge_run_leases(*bot_id, Some(*run_id));
        }
        state.wakeup.notify();
    }

    // 2. Cancel runs on their target computers, stop nested subagents, and stop background shells
    let mut incomplete_err: Option<String> = None;
    for (run_id, bot_id, target_comp, _) in &runs {
        if let Some(target) = resolve_computer_target(state, *target_comp, *bot_id).await {
            if let TurnCancelOutcome::TransportError(err) = state
                .computer
                .cancel_turn_with_auth(
                    &target.base_url,
                    target.control_token.as_deref(),
                    target.control_epoch,
                    *run_id,
                )
                .await
                && incomplete_err.is_none()
            {
                incomplete_err = Some(err);
            }
            if let Err(err) = state
                .computer
                .stop_background_shells_with_auth(
                    &target.base_url,
                    target.control_token.as_deref(),
                    target.control_epoch,
                    *bot_id,
                    &[*run_id],
                )
                .await
                && incomplete_err.is_none()
            {
                incomplete_err = Some(err);
            }
        }
    }

    if let Err(err) = stop_subagents_recursive(state, &run_ids).await
        && incomplete_err.is_none()
    {
        incomplete_err = Some(err);
    }

    // 3. Release bot_run_leases ONLY for terminal runs
    let _ = sqlx::query(
        r#"
        DELETE FROM bot_run_leases
        WHERE run_id IN (
            SELECT id FROM runs
            WHERE id = ANY($1)
              AND status IN ('cancelled', 'completed', 'failed', 'interrupted')
        )
        "#,
    )
    .bind(&run_ids)
    .execute(&state.pool)
    .await;

    if let Some(err) = incomplete_err {
        return Err(ApiError::unavailable(
            "outcome_stop_incomplete",
            format!("Branch stop incomplete: {err}"),
        ));
    }

    Ok(json!({ "ok": true }))
}

/// `POST /api/v0/bots/:id/stop` — stops all queued/running runs (and retries any previously
/// fenced runs/subagents with `cancelTransportPending = true`), active outcome work items, and subagents.
pub async fn stop_bot(state: &AppState, auth: &AuthContext, bot_id: Uuid) -> ApiResult<Value> {
    assert_bot_ownership(state, auth, bot_id).await?;

    let run_rows = sqlx::query(
        r#"
        SELECT id, target_computer_id, status
        FROM runs
        WHERE bot_id = $1
          AND (
              status IN ('queued', 'running')
              OR (status = 'cancelled' AND COALESCE((result_summary->>'cancelTransportPending')::boolean, false) = true)
          )
        "#,
    )
    .bind(bot_id)
    .fetch_all(&state.pool)
    .await?;

    let mut runs = Vec::with_capacity(run_rows.len());
    let mut had_active_run = false;
    for r in run_rows {
        let status: String = r.try_get("status")?;
        if matches!(status.as_str(), "queued" | "running") {
            had_active_run = true;
        }
        runs.push((
            r.try_get::<Uuid, _>("id")?,
            r.try_get::<Option<Uuid>, _>("target_computer_id")?,
            status,
        ));
    }
    let active_run_ids: Vec<Uuid> = runs
        .iter()
        .filter(|(_, _, st)| matches!(st.as_str(), "queued" | "running"))
        .map(|(id, _, _)| *id)
        .collect();
    let all_run_ids: Vec<Uuid> = runs.iter().map(|(id, _, _)| *id).collect();

    // Capture computers of any runs with pending background shells BEFORE the transaction clears them.
    let pending_bg_computer_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT target_computer_id
        FROM runs
        WHERE bot_id = $1
          AND target_computer_id IS NOT NULL
          AND background_work_pending = true
        "#,
    )
    .bind(bot_id)
    .fetch_all(&state.pool)
    .await?;

    // Also include parent_run_ids of any active or cancel-pending subagents belonging to this bot
    let extra_sub_parents: Vec<Uuid> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT parent_run_id
        FROM subagents
        WHERE parent_bot_id = $1
          AND (
              status IN ('queued', 'running', 'waiting')
              OR COALESCE((result->>'cancelTransportPending')::boolean, false) = true
          )
        "#,
    )
    .bind(bot_id)
    .fetch_all(&state.pool)
    .await?;

    {
        let mut tx = state.pool.begin().await?;

        if !active_run_ids.is_empty() {
            sqlx::query(
                r#"
                UPDATE runs
                SET status = 'cancelled',
                    result_summary = jsonb_set(COALESCE(result_summary, '{}'::jsonb), '{cancelTransportPending}', 'true'::jsonb),
                    completed_at = COALESCE(completed_at, now()),
                    updated_at = now()
                WHERE id = ANY($1)
                "#,
            )
            .bind(&active_run_ids)
            .execute(&mut *tx)
            .await?;

            let run_id_strs: Vec<String> = active_run_ids.iter().map(Uuid::to_string).collect();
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
        }

        // Pause/cancel active outcome work items assigned to this bot
        sqlx::query(
            r#"
            UPDATE outcome_work_items
            SET status = 'paused',
                status_reason = 'stopped_by_user',
                updated_at = now()
            WHERE bot_id = $1
              AND status IN ('queued', 'running')
            "#,
        )
        .bind(bot_id)
        .execute(&mut *tx)
        .await?;

        suppress_background_shells_in_tx(&mut tx, &active_run_ids, Some(bot_id), true).await?;
        Spec010PluginRepo::revoke_credential_approvals_for_runs_in_tx(
            &mut tx,
            &all_run_ids,
            "bot_stopped",
        )
        .await?;

        sqlx::query("DELETE FROM bot_run_leases WHERE bot_id = $1")
            .bind(bot_id)
            .execute(&mut *tx)
            .await?;

        if had_active_run {
            EventLogRepo::append_in_tx(
                &mut tx,
                &NewEvent {
                    topic: event_topics::RUN_CANCELLED.to_owned(),
                    entity_id: Some(bot_id.to_string()),
                    payload: json!({
                        "botId": bot_id,
                        "runIds": active_run_ids,
                    }),
                },
            )
            .await?;
        }

        tx.commit().await?;
        state.plugins.purge_run_leases(bot_id, None);
        state.wakeup.notify();
    }

    let mut incomplete_err: Option<String> = None;
    let mut bg_targets: Vec<crate::stop::ComputerTarget> = Vec::new();
    for (run_id, target_comp, _) in &runs {
        if let Some(target) = resolve_computer_target(state, *target_comp, bot_id).await {
            if !bg_targets.iter().any(|t| t.base_url == target.base_url) {
                bg_targets.push(target.clone());
            }
            match state
                .computer
                .cancel_turn_with_auth(
                    &target.base_url,
                    target.control_token.as_deref(),
                    target.control_epoch,
                    *run_id,
                )
                .await
            {
                TurnCancelOutcome::TransportError(err) => {
                    if incomplete_err.is_none() {
                        incomplete_err = Some(err);
                    }
                }
                TurnCancelOutcome::Cancelled | TurnCancelOutcome::NotDispatched => {
                    let _ = clear_run_cancel_pending(&state.pool, *run_id).await;
                }
            }
        } else {
            let _ = clear_run_cancel_pending(&state.pool, *run_id).await;
        }
    }
    // Include computers from completed runs that still had pending background shells plus the default computer.
    for bg_comp_id in pending_bg_computer_ids {
        if let Some(target) = resolve_computer_target(state, Some(bg_comp_id), bot_id).await
            && !bg_targets.iter().any(|t| t.base_url == target.base_url)
        {
            bg_targets.push(target);
        }
    }
    if let Some(default_target) = resolve_computer_target(state, None, bot_id).await
        && !bg_targets
            .iter()
            .any(|t| t.base_url == default_target.base_url)
    {
        bg_targets.push(default_target);
    }
    for target in &bg_targets {
        let _ = state
            .computer
            .stop_background_shells_with_auth(
                &target.base_url,
                target.control_token.as_deref(),
                target.control_epoch,
                bot_id,
                &[],
            )
            .await;
    }

    let mut sub_roots = all_run_ids;
    sub_roots.extend(extra_sub_parents);
    sub_roots.sort();
    sub_roots.dedup();

    if let Err(err) = stop_subagents_recursive(state, &sub_roots).await
        && incomplete_err.is_none()
    {
        incomplete_err = Some(err);
    }

    if let Some(err) = incomplete_err {
        return Err(ApiError::unavailable(
            "bot_stop_incomplete",
            format!("Bot stop incomplete: {err}"),
        ));
    }

    Ok(json!({ "hadActiveRun": had_active_run }))
}
