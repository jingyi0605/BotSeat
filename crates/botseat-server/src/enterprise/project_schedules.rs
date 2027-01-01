//! Project Space Registered Routines & Execution Gate (`Spec 024.1` Task 2.2 / `Hub Spec 015`).
//!
//! Responsibilities:
//! - Desktop CRUD endpoints under `/api/enterprise/projects/{id}/schedules*`:
//!   - `GET /api/enterprise/projects/{id}/schedules` (retry unsynced local changes, fetch Hub list,
//!     enrich own entries with local routine detail & `hubSynced`, sort own entries first)
//!   - `POST /api/enterprise/projects/{id}/schedules` (bind strictly to instance primary bot and
//!     local project channel, ignoring client `botId`; register on Hub via `PUT`; roll back local
//!     routine on Hub failure)
//!   - `GET /api/enterprise/projects/{id}/schedules/{routine_id}` (own: local routine + executions
//!     + Hub summary; others: Hub summary only)
//!   - `PATCH /api/enterprise/projects/{id}/schedules/{routine_id}` (local first, then Hub; keep
//!     local with `hubSynced=false` on Hub failure and retry on next list)
//!   - `DELETE /api/enterprise/projects/{id}/schedules/{routine_id}` (local disable + `pendingDelete` + `hubSynced=false` first, then Hub DELETE; hard-delete locally on Hub success/404, keep local `hubSynced=false` on failure to retry on next list)
//!   - `POST /api/enterprise/projects/{id}/schedules/{routine_id}/toggle` (local first, then Hub)
//!   - `POST /api/enterprise/projects/{id}/schedules/{routine_id}/test-run` (trigger local test run)
//! - Self-healing (`sync_project_schedules`): routines follow a changed primary bot, and
//!   registrations that Hub paused or dropped are re-registered once the seat is authorized again.
//! - Internal worker gate & run-reporting endpoints:
//!   - `POST /api/internal/enterprise/projects/{id}/schedules/{routine_id}/check-gate`
//!   - `POST /api/internal/enterprise/projects/{id}/schedules/{routine_id}/report-run`

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use botseat_core::enums::{
    BotStatus, EnterpriseLifecycle, RoutineExecutionKind, RoutineScheduleKind, SpacePolicyState,
    SpaceType,
};
use botseat_core::event_topics;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::{NewEvent, Routine};
use botseat_core::routine::{
    compute_next_cron_naive, validate_cron_schedules, validate_interval_seconds,
};
use botseat_db::{
    CreateRoutineInput, EventLogRepo, Spec005BotRepo, Spec005CalendarRepo, Spec005RoutineRepo,
    Spec011CollabRepo, UpdateRoutineInput,
};
use botseat_hub_protocol::errors::ERR_PRIMARY_BOT_REQUIRED;
use botseat_hub_protocol::paths::hub as hub_paths;
use botseat_hub_protocol::project::{
    ProjectScheduleKind, ProjectScheduleRunReport, ProjectScheduleRunStatus, ProjectScheduleUpsert,
};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tracing::warn;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::enterprise::project_routes::{
    api_error_code_and_message, extract_user_enterprise_bearer, require_enterprise_projects,
};
use crate::error::{ApiError, ApiResult};
use crate::spec005::bots::load_owned_bot;
use crate::spec005::routines::{
    deduplicate_bot_routine_slug, normalize_routine_slug, recompute_routine_next_run_at,
};
use crate::state::AppState;

const PROMPT_SUMMARY_MAX_CHARS: usize = 200;

/// RFC 3986 unreserved-preserving percent-encoding set for query values and path segments.
const UNRESERVED_ENCODE_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn encode_uri_component(raw: &str) -> String {
    percent_encoding::utf8_percent_encode(raw, UNRESERVED_ENCODE_SET).to_string()
}

/// Build a concise single-line summary of a routine prompt for Hub registration.
pub fn build_prompt_summary(prompt: &str) -> String {
    let normalized = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let prefix: String = chars.by_ref().take(PROMPT_SUMMARY_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// Read `projectId`, `seatId`, `hubSynced`, and `pendingDelete` metadata from `routine.trigger_config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRoutineTriggerMeta {
    pub project_id: String,
    pub seat_id: Option<String>,
    pub hub_synced: bool,
    pub pending_delete: bool,
}

pub fn parse_project_routine_trigger_meta(
    trigger_config: &Value,
) -> Option<ProjectRoutineTriggerMeta> {
    let project_id = trigger_config
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let seat_id = trigger_config
        .get("seatId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let hub_synced = trigger_config
        .get("hubSynced")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let pending_delete = trigger_config
        .get("pendingDelete")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Some(ProjectRoutineTriggerMeta {
        project_id,
        seat_id,
        hub_synced,
        pending_delete,
    })
}

fn schedule_kind_to_hub(kind: RoutineScheduleKind) -> ApiResult<ProjectScheduleKind> {
    match kind {
        RoutineScheduleKind::Cron => Ok(ProjectScheduleKind::Cron),
        RoutineScheduleKind::Interval => Ok(ProjectScheduleKind::Interval),
        RoutineScheduleKind::Event => Err(ApiError::bad_request(
            "invalid_schedule_kind",
            "Project schedules only support 'cron' or 'interval' schedule kinds",
        )),
    }
}

/// Hub keeps a single `cronExpression` for display, so multiple expressions are joined with "; ".
fn hub_cron_expression(routine: &Routine) -> Option<String> {
    routine.cron_expression.as_ref()?;
    let all: Vec<&str> = routine
        .trigger_config
        .get("schedules")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if all.len() > 1 {
        Some(all.join("; "))
    } else {
        routine.cron_expression.clone()
    }
}

fn routine_to_hub_upsert(routine: &Routine, seat_id: &str) -> ApiResult<ProjectScheduleUpsert> {
    let schedule_kind = schedule_kind_to_hub(routine.schedule_kind)?;
    Ok(ProjectScheduleUpsert {
        seat_id: seat_id.to_owned(),
        name: routine.name.clone(),
        prompt_summary: build_prompt_summary(&routine.prompt),
        schedule_kind,
        cron_expression: hub_cron_expression(routine),
        interval_seconds: routine.interval_seconds,
        timezone: routine.timezone.clone(),
        enabled: routine.enabled,
        next_run_at: routine.next_run_at.map(|t| t.to_rfc3339()),
    })
}

fn routine_to_local_schedule_view(
    project_id: &str,
    seat_id: &str,
    owner_member_id: &str,
    routine: &Routine,
    hub_synced: bool,
) -> Value {
    let schedule_kind = match routine.schedule_kind {
        RoutineScheduleKind::Cron => "cron",
        RoutineScheduleKind::Interval => "interval",
        RoutineScheduleKind::Event => "event",
    };
    json!({
        "scheduleId": routine.id.to_string(),
        "projectId": project_id,
        "seatId": seat_id,
        "routineRef": routine.id.to_string(),
        "ownerMemberId": owner_member_id,
        "ownedByMe": true,
        "name": routine.name,
        "promptSummary": build_prompt_summary(&routine.prompt),
        "scheduleKind": schedule_kind,
        "cronExpression": hub_cron_expression(routine),
        "intervalSeconds": routine.interval_seconds,
        "timezone": routine.timezone,
        "status": if routine.enabled { "enabled" } else { "disabled" },
        "nextRunAt": routine.next_run_at.map(|t| t.to_rfc3339()),
        "updatedAt": routine.updated_at.to_rfc3339(),
        "hubSynced": hub_synced,
    })
}

fn row_to_routine(row: &sqlx::postgres::PgRow) -> ApiResult<Routine> {
    let kind_str: String = row.try_get("schedule_kind")?;
    let schedule_kind: RoutineScheduleKind = kind_str.parse()?;
    Ok(Routine {
        id: row.try_get("id")?,
        bot_id: row.try_get("bot_id")?,
        channel_id: row.try_get("channel_id")?,
        executor_bot_id: row.try_get("executor_bot_id")?,
        slug: row.try_get("slug")?,
        name: row.try_get("name")?,
        prompt: row.try_get("prompt")?,
        schedule_kind,
        cron_expression: row.try_get("cron_expression")?,
        interval_seconds: row.try_get("interval_seconds")?,
        timezone_mode: row.try_get("timezone_mode")?,
        timezone: row.try_get("timezone")?,
        trigger_config: row.try_get("trigger_config")?,
        required_isolation_rank: row.try_get("required_isolation_rank")?,
        target_computer_id: row.try_get("target_computer_id")?,
        desktop_required: row.try_get("desktop_required")?,
        enabled: row.try_get("enabled")?,
        current_revision: row.try_get("current_revision")?,
        next_run_at: row.try_get("next_run_at")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

async fn list_local_project_routines(pool: &PgPool, project_id: &str) -> ApiResult<Vec<Routine>> {
    let rows = sqlx::query(
        r#"
        SELECT id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
               cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
               required_isolation_rank, target_computer_id, desktop_required, enabled,
               current_revision, next_run_at, created_at, updated_at
        FROM routines
        WHERE trigger_config->>'projectId' = $1
        ORDER BY created_at DESC
        "#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_routine).collect()
}

async fn set_routine_hub_synced(pool: &PgPool, routine_id: Uuid, synced: bool) -> ApiResult<()> {
    sqlx::query(
        r#"
        UPDATE routines
        SET trigger_config = jsonb_set(
                COALESCE(trigger_config, '{}'::jsonb),
                '{hubSynced}',
                to_jsonb($2::boolean),
                true
            ),
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(routine_id)
    .bind(synced)
    .execute(pool)
    .await?;
    Ok(())
}

async fn mark_routine_pending_delete(pool: &PgPool, routine_id: Uuid) -> ApiResult<Routine> {
    let row = sqlx::query(
        r#"
        UPDATE routines
        SET enabled = false,
            trigger_config = COALESCE(trigger_config, '{}'::jsonb)
                || '{"hubSynced": false, "pendingDelete": true}'::jsonb,
            updated_at = now()
        WHERE id = $1
        RETURNING id, bot_id, channel_id, executor_bot_id, slug, name, prompt, schedule_kind,
                  cron_expression, interval_seconds, timezone_mode, timezone, trigger_config,
                  required_isolation_rank, target_computer_id, desktop_required, enabled,
                  current_revision, next_run_at, created_at, updated_at
        "#,
    )
    .bind(routine_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| {
        ApiError::not_found("routine_not_found", "Project schedule routine not found")
    })?;
    row_to_routine(&row)
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedInstanceSeat {
    pub seat_id: String,
    pub status: String,
    pub bot_id: Option<String>,
}

/// Resolve this instance's non-REMOVED seat in `project_id` from Hub `GET /api/v1/projects/{id}/seats`.
pub(crate) async fn resolve_instance_seat_from_hub(
    state: &AppState,
    member_id: &str,
    user_bearer: Option<&str>,
    as_primary_bot_id: Option<&str>,
    project_id: &str,
) -> ApiResult<ResolvedInstanceSeat> {
    let my_inst = state
        .config
        .instance_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::unavailable(
                "hub_unreachable_fail_closed",
                "Enterprise instanceId is not configured",
            )
        })?;
    let path = hub_paths::project_seats(project_id);
    let resp = match as_primary_bot_id {
        Some(bot_id) => {
            state
                .enterprise
                .hub_client
                .get_project_json_as_primary_bot(&state.config, member_id, bot_id, &path)
                .await?
        }
        None => {
            state
                .enterprise
                .hub_client
                .get_project_json(&state.config, member_id, user_bearer, &path)
                .await?
        }
    };
    let seats = resp
        .get("seats")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for seat in seats {
        let inst = seat
            .get("instanceId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let status = seat
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if inst == my_inst && !status.eq_ignore_ascii_case("REMOVED") {
            let seat_id = seat
                .get("seatId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| {
                    ApiError::not_found(
                        "project_seat_not_found",
                        "No active seat found for this instance in the project",
                    )
                })?;
            let mention_handle = seat
                .get("mentionHandle")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            // Best-effort refresh local project channel metadata cache
            let ent_id = state
                .config
                .space_env
                .enterprise_id
                .as_deref()
                .unwrap_or("enterprise");
            let collab_repo = Spec011CollabRepo::new(state.pool.clone());
            if let Ok(Some(binding)) = collab_repo
                .get_channel_binding_by_project_id(ent_id, project_id)
                .await
            {
                let mut patch = json!({
                    "mySeatId": seat_id,
                    "mySeatStatus": status,
                });
                if let Some(ref h) = mention_handle
                    && let Some(obj) = patch.as_object_mut()
                {
                    obj.insert("myMentionHandle".to_owned(), Value::String(h.clone()));
                }
                let _ = collab_repo
                    .merge_channel_metadata(binding.channel_id, &patch)
                    .await;
            }
            let bot_id = seat
                .get("primaryBotId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            return Ok(ResolvedInstanceSeat {
                seat_id,
                status: status.to_owned(),
                bot_id,
            });
        }
    }
    Err(ApiError::not_found(
        "project_seat_not_found",
        "This instance does not hold an active seat in the target project",
    ))
}

async fn verify_owned_project_routine(
    state: &AppState,
    auth: &AuthContext,
    project_id: &str,
    routine_id_raw: &str,
) -> ApiResult<(Routine, ProjectRoutineTriggerMeta)> {
    let routine_id = Uuid::parse_str(routine_id_raw.trim()).map_err(|_| {
        ApiError::not_found("routine_not_found", "Project schedule routine not found")
    })?;
    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    let routine = r_repo.get_routine(routine_id).await?.ok_or_else(|| {
        ApiError::not_found("routine_not_found", "Project schedule routine not found")
    })?;
    let meta = parse_project_routine_trigger_meta(&routine.trigger_config).ok_or_else(|| {
        ApiError::not_found("routine_not_found", "Routine is not bound to this project")
    })?;
    if meta.project_id != project_id {
        return Err(ApiError::not_found(
            "routine_not_found",
            "Routine does not belong to this project",
        ));
    }
    if let Some(bid) = routine.bot_id.or(routine.executor_bot_id) {
        let _ = load_owned_bot(state, auth, bid).await?;
    }
    Ok((routine, meta))
}

async fn emit_project_schedule_changed(
    state: &AppState,
    project_id: &str,
    seat_id: Option<&str>,
    routine_ref: &str,
    action: &str,
) {
    let ev_repo = EventLogRepo::new(state.pool.clone());
    let _ = ev_repo
        .append(&NewEvent {
            topic: event_topics::ENTERPRISE_PROJECT_SCHEDULE_CHANGED.to_owned(),
            entity_id: Some(project_id.to_owned()),
            payload: json!({
                "projectId": project_id,
                "seatId": seat_id,
                "routineRef": routine_ref,
                "action": action,
            }),
        })
        .await;
    state.wakeup.notify();
}

async fn resolve_routine_primary_bot_identity(
    state: &AppState,
    routine: &Routine,
    fallback_member_id: &str,
) -> ApiResult<(String, String)> {
    if let Some(bid) = routine.bot_id.or(routine.executor_bot_id)
        && let Some(bot) = Spec005BotRepo::new(state.pool.clone()).get_bot(bid).await?
    {
        return Ok((bot.owner_user_id, bot.id.to_string()));
    }
    let collab_repo = Spec011CollabRepo::new(state.pool.clone());
    if let Some((pbot_id, owner_id, _, _)) = collab_repo
        .find_active_enterprise_primary_bot(Some(fallback_member_id))
        .await?
    {
        return Ok((owner_id, pbot_id.to_string()));
    }
    Err(ApiError::conflict(
        ERR_PRIMARY_BOT_REQUIRED,
        "No active enterprise primary bot is available on this instance",
    ))
}

async fn resolve_routine_seat_id(
    state: &AppState,
    fallback_member_id: &str,
    project_id: &str,
    routine: &Routine,
    meta_seat_id: Option<&str>,
) -> ApiResult<String> {
    if let Some(sid) = meta_seat_id.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(sid.to_owned());
    }
    let (member_id, bot_id) =
        resolve_routine_primary_bot_identity(state, routine, fallback_member_id).await?;
    let seat =
        resolve_instance_seat_from_hub(state, &member_id, None, Some(&bot_id), project_id).await?;
    Ok(seat.seat_id)
}

/// Pause and rebind all local project schedules for `project_id` owned by `owner_user_id`
/// when the seat's participating bot is replaced (`enabled = false` so the owner must confirm
/// resuming them under the new bot).
pub(crate) async fn pause_and_rebind_project_schedules_for_bot(
    state: &AppState,
    owner_user_id: &str,
    project_id: &str,
    new_bot_id: Uuid,
) -> ApiResult<usize> {
    let routines = list_local_project_routines(&state.pool, project_id).await?;
    let bot_repo = Spec005BotRepo::new(state.pool.clone());
    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    let mut updated = 0usize;

    for routine in routines {
        let pending_delete = parse_project_routine_trigger_meta(&routine.trigger_config)
            .is_some_and(|m| m.pending_delete);
        if pending_delete {
            continue;
        }
        if let Some(old_bid) = routine.bot_id.or(routine.executor_bot_id)
            && let Ok(Some(old_bot)) = bot_repo.get_bot(old_bid).await
            && old_bot.owner_user_id != owner_user_id
        {
            continue;
        }
        let slug = deduplicate_bot_routine_slug(&r_repo, Some(new_bot_id), &routine.slug).await?;
        sqlx::query(
            r#"
            UPDATE routines
            SET bot_id = $2,
                executor_bot_id = $2,
                slug = $3,
                enabled = false,
                trigger_config = COALESCE(trigger_config, '{}'::jsonb) || '{"hubSynced": true}'::jsonb,
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(routine.id)
        .bind(new_bot_id)
        .bind(slug)
        .execute(&state.pool)
        .await?;
        updated += 1;
    }

    if updated > 0 {
        state.wakeup.notify();
    }
    Ok(updated)
}

/// Move a project routine to the seat's active bot (or primary bot fallback) ONLY when its bound
/// bot is no longer active or no longer matches the project's bound seat bot.
async fn rebind_project_routine_to_primary_bot(
    state: &AppState,
    routine: &Routine,
) -> ApiResult<Routine> {
    let pending_delete = parse_project_routine_trigger_meta(&routine.trigger_config)
        .is_none_or(|m| m.pending_delete);
    let Some(old_bot_id) = routine.bot_id.or(routine.executor_bot_id) else {
        return Ok(routine.clone());
    };
    let Some(old_bot) = Spec005BotRepo::new(state.pool.clone())
        .get_bot(old_bot_id)
        .await?
    else {
        return Ok(routine.clone());
    };
    if pending_delete {
        return Ok(routine.clone());
    }
    // Check if the project channel explicitly binds a custom seat bot; if so, keep the routine
    // bound to that active seat bot rather than forcing it back to the instance primary bot.
    let bound_seat_bot_id: Option<Uuid> = if let Some(cid) = routine.channel_id {
        Spec011CollabRepo::new(state.pool.clone())
            .get_channel_metadata(cid)
            .await
            .ok()
            .flatten()
            .and_then(|meta| {
                meta.get("mySeatBotId")
                    .and_then(Value::as_str)
                    .and_then(|s| Uuid::parse_str(s.trim()).ok())
            })
    } else {
        None
    };
    if let Some(seat_bot_id) = bound_seat_bot_id {
        if seat_bot_id == old_bot_id && old_bot.is_active() {
            return Ok(routine.clone());
        }
    } else if old_bot.is_primary && old_bot.status == BotStatus::Active {
        return Ok(routine.clone());
    }
    let Some((new_bot_id, new_owner, _, _)) = Spec011CollabRepo::new(state.pool.clone())
        .find_active_enterprise_primary_bot(Some(&old_bot.owner_user_id))
        .await?
    else {
        return Ok(routine.clone());
    };
    // Never move a routine across owners.
    if new_owner != old_bot.owner_user_id || new_bot_id == old_bot_id {
        return Ok(routine.clone());
    }
    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    let slug = deduplicate_bot_routine_slug(&r_repo, Some(new_bot_id), &routine.slug).await?;
    sqlx::query(
        r#"
        UPDATE routines
        SET bot_id = $2,
            executor_bot_id = $2,
            slug = $3,
            trigger_config = COALESCE(trigger_config, '{}'::jsonb) || '{"hubSynced": false}'::jsonb,
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(routine.id)
    .bind(new_bot_id)
    .bind(slug)
    .execute(&state.pool)
    .await?;
    // The project channel must contain the bot that now executes the routine.
    if let Some(channel_id) = routine.channel_id {
        sqlx::query("DELETE FROM channel_members WHERE channel_id = $1 AND bot_id = $2")
            .bind(channel_id)
            .bind(old_bot_id)
            .execute(&state.pool)
            .await?;
        sqlx::query(
            r#"
            INSERT INTO channel_members (channel_id, bot_id, ordinal, created_at)
            VALUES ($1, $2, 0, now())
            ON CONFLICT (channel_id, bot_id) DO NOTHING
            "#,
        )
        .bind(channel_id)
        .bind(new_bot_id)
        .execute(&state.pool)
        .await?;
    }
    r_repo.get_routine(routine.id).await?.ok_or_else(|| {
        ApiError::not_found("routine_not_found", "Project schedule routine not found")
    })
}

async fn rebind_project_routines(state: &AppState, routines: &[Routine]) {
    for routine in routines {
        if let Err(err) = rebind_project_routine_to_primary_bot(state, routine).await {
            warn!(
                routine_id = %routine.id,
                error = ?err,
                "Failed rebinding project routine to the current primary bot"
            );
        }
    }
}

/// Rebind every local project routine after the instance's primary bot changed.
pub(crate) async fn rebind_all_project_routines(state: &AppState) {
    let ids: Vec<Uuid> = match sqlx::query_scalar(
        "SELECT id FROM routines WHERE COALESCE(trigger_config->>'projectId', '') <> ''",
    )
    .fetch_all(&state.pool)
    .await
    {
        Ok(ids) => ids,
        Err(err) => {
            warn!(error = %err, "Failed listing project routines for primary bot rebinding");
            return;
        }
    };
    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    let mut routines = Vec::with_capacity(ids.len());
    for id in ids {
        if let Ok(Some(routine)) = r_repo.get_routine(id).await {
            routines.push(routine);
        }
    }
    rebind_project_routines(state, &routines).await;
}

async fn sync_routine_upsert_to_hub(
    state: &AppState,
    fallback_member_id: &str,
    project_id: &str,
    routine: &Routine,
    seat_id: &str,
) -> ApiResult<Value> {
    let routine = &rebind_project_routine_to_primary_bot(state, routine).await?;
    let (member_id, bot_id) =
        resolve_routine_primary_bot_identity(state, routine, fallback_member_id).await?;
    let upsert = routine_to_hub_upsert(routine, seat_id)?;
    let body = serde_json::to_value(&upsert).unwrap_or_else(|_| json!({}));
    let path = hub_paths::project_schedule_item(
        &encode_uri_component(project_id),
        &encode_uri_component(&routine.id.to_string()),
    );
    state
        .enterprise
        .hub_client
        .put_project_json_as_primary_bot(&state.config, &member_id, &bot_id, &path, &body)
        .await
}

async fn delete_routine_from_hub(
    state: &AppState,
    fallback_member_id: &str,
    project_id: &str,
    routine: &Routine,
    seat_id: &str,
) -> ApiResult<Value> {
    let (member_id, bot_id) =
        resolve_routine_primary_bot_identity(state, routine, fallback_member_id).await?;
    let path = format!(
        "{}?seatId={}",
        hub_paths::project_schedule_item(
            &encode_uri_component(project_id),
            &encode_uri_component(&routine.id.to_string()),
        ),
        encode_uri_component(seat_id),
    );
    state
        .enterprise
        .hub_client
        .delete_project_json_as_primary_bot(&state.config, &member_id, &bot_id, &path)
        .await
}

/// Shared Hub-sync helper for generic routine endpoints (`PATCH /api/v0/routines/:id`,
/// `pause`, `resume`) and the `UpdateRoutine` bot tool when modifying a project-bound routine.
/// Returns `Ok(true)` if Hub sync succeeded, or `Ok(false)` if local change was kept with
/// `hubSynced = false` for automatic retry on next list.
pub async fn sync_project_routine_after_local_update(
    state: &AppState,
    member_id: &str,
    routine: &mut Routine,
    meta: &ProjectRoutineTriggerMeta,
) -> ApiResult<bool> {
    set_routine_hub_synced(&state.pool, routine.id, false).await?;
    if let Some(obj) = routine.trigger_config.as_object_mut() {
        obj.insert("hubSynced".to_owned(), Value::Bool(false));
    }
    let seat_id = match resolve_routine_seat_id(
        state,
        member_id,
        &meta.project_id,
        routine,
        meta.seat_id.as_deref(),
    )
    .await
    {
        Ok(sid) => sid,
        Err(err) => {
            warn!(
                project_id = %meta.project_id,
                routine_id = %routine.id,
                error = ?err,
                "Failed resolving seatId for project routine Hub sync; marked hubSynced=false"
            );
            emit_project_schedule_changed(
                state,
                &meta.project_id,
                meta.seat_id.as_deref(),
                &routine.id.to_string(),
                "upserted",
            )
            .await;
            return Ok(false);
        }
    };
    match sync_routine_upsert_to_hub(state, member_id, &meta.project_id, routine, &seat_id).await {
        Ok(_) => {
            set_routine_hub_synced(&state.pool, routine.id, true).await?;
            if let Some(obj) = routine.trigger_config.as_object_mut() {
                obj.insert("hubSynced".to_owned(), Value::Bool(true));
            }
            emit_project_schedule_changed(
                state,
                &meta.project_id,
                Some(&seat_id),
                &routine.id.to_string(),
                "upserted",
            )
            .await;
            Ok(true)
        }
        Err(err) => {
            let (code, msg) = api_error_code_and_message(&err);
            warn!(
                project_id = %meta.project_id,
                routine_id = %routine.id,
                error_code = %code,
                error_message = %msg,
                "Hub sync failed after generic project routine mutation; marked hubSynced=false"
            );
            emit_project_schedule_changed(
                state,
                &meta.project_id,
                Some(&seat_id),
                &routine.id.to_string(),
                "upserted",
            )
            .await;
            Ok(false)
        }
    }
}

/// Shared Hub-sync deletion helper for generic routine DELETE and `UpdateRoutine(delete)`
/// on project-bound routines. Returns `(hub_synced, pending_delete)`.
pub async fn delete_project_routine_with_hub_sync(
    state: &AppState,
    member_id: &str,
    routine: &Routine,
    meta: &ProjectRoutineTriggerMeta,
) -> ApiResult<(bool, bool)> {
    let _ = mark_routine_pending_delete(&state.pool, routine.id).await?;
    let seat_res = resolve_routine_seat_id(
        state,
        member_id,
        &meta.project_id,
        routine,
        meta.seat_id.as_deref(),
    )
    .await;
    let hub_res = match seat_res {
        Ok(ref sid) => {
            delete_routine_from_hub(state, member_id, &meta.project_id, routine, sid).await
        }
        Err(err) => Err(err),
    };
    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    match hub_res {
        Ok(_) => {
            let _ = r_repo.delete_routine(routine.id).await?;
            emit_project_schedule_changed(
                state,
                &meta.project_id,
                meta.seat_id.as_deref(),
                &routine.id.to_string(),
                "deleted",
            )
            .await;
            Ok((true, false))
        }
        Err(err) if is_hub_not_found(&err) => {
            let _ = r_repo.delete_routine(routine.id).await?;
            emit_project_schedule_changed(
                state,
                &meta.project_id,
                meta.seat_id.as_deref(),
                &routine.id.to_string(),
                "deleted",
            )
            .await;
            Ok((true, false))
        }
        Err(err) => {
            let (code, msg) = api_error_code_and_message(&err);
            warn!(
                project_id = %meta.project_id,
                routine_id = %routine.id,
                error_code = %code,
                error_message = %msg,
                "Hub DELETE failed for generic project routine delete; kept local pendingDelete=true"
            );
            emit_project_schedule_changed(
                state,
                &meta.project_id,
                meta.seat_id.as_deref(),
                &routine.id.to_string(),
                "deleted",
            )
            .await;
            Ok((false, true))
        }
    }
}

fn is_hub_not_found(err: &ApiError) -> bool {
    matches!(
        err,
        ApiError::Custom {
            status: StatusCode::NOT_FOUND,
            ..
        }
    )
}

async fn retry_unsynced_project_routines(
    state: &AppState,
    member_id: &str,
    project_id: &str,
    local_routines: &[Routine],
) {
    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    for routine in local_routines {
        let Some(meta) = parse_project_routine_trigger_meta(&routine.trigger_config) else {
            continue;
        };
        if meta.hub_synced {
            continue;
        }
        let seat_id = match resolve_routine_seat_id(
            state,
            member_id,
            project_id,
            routine,
            meta.seat_id.as_deref(),
        )
        .await
        {
            Ok(sid) => sid,
            Err(err) => {
                warn!(
                    project_id = %project_id,
                    routine_id = %routine.id,
                    error = ?err,
                    "Retry sync skipped: could not resolve seatId"
                );
                continue;
            }
        };
        if meta.pending_delete {
            match delete_routine_from_hub(state, member_id, project_id, routine, &seat_id).await {
                Ok(_) => {
                    let _ = r_repo.delete_routine(routine.id).await;
                }
                Err(err) if is_hub_not_found(&err) => {
                    let _ = r_repo.delete_routine(routine.id).await;
                }
                Err(err) => {
                    warn!(
                        project_id = %project_id,
                        routine_id = %routine.id,
                        error = ?err,
                        "Retry DELETE for unsynced project schedule failed; will retry on next list"
                    );
                }
            }
            continue;
        }
        match sync_routine_upsert_to_hub(state, member_id, project_id, routine, &seat_id).await {
            Ok(_) => {
                let _ = set_routine_hub_synced(&state.pool, routine.id, true).await;
            }
            Err(err) => {
                warn!(
                    project_id = %project_id,
                    routine_id = %routine.id,
                    error = ?err,
                    "Retry PUT for unsynced project schedule failed; will retry on next list"
                );
            }
        }
    }
}

/// Re-register synced local routines that Hub shows as `paused` or no longer lists, provided the
/// seat is `AUTHORIZED` again. Returns the number of routines re-registered.
async fn reregister_stale_project_routines(
    state: &AppState,
    member_id: &str,
    user_bearer: Option<&str>,
    project_id: &str,
    hub_list: &Value,
) -> ApiResult<usize> {
    let listed = hub_schedule_items(hub_list);
    let stale: Vec<Routine> = list_local_project_routines(&state.pool, project_id)
        .await?
        .into_iter()
        .filter(|routine| {
            let pending_delete = parse_project_routine_trigger_meta(&routine.trigger_config)
                .is_none_or(|m| m.pending_delete);
            let routine_ref = routine.id.to_string();
            let entry = listed
                .iter()
                .find(|it| it.get("routineRef").and_then(Value::as_str) == Some(&routine_ref));
            !pending_delete
                && entry.is_none_or(|it| {
                    it.get("status")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case("paused"))
                })
        })
        .collect();
    if stale.is_empty() {
        return Ok(0);
    }
    let seat =
        resolve_instance_seat_from_hub(state, member_id, user_bearer, None, project_id).await?;
    if !seat.status.eq_ignore_ascii_case("AUTHORIZED") {
        return Ok(0);
    }
    let mut registered = 0;
    for routine in &stale {
        // A re-added member gets a new seat; keep the routine pointed at the current one.
        sqlx::query(
            r#"
            UPDATE routines
            SET trigger_config = COALESCE(trigger_config, '{}'::jsonb)
                    || jsonb_build_object('seatId', $2::text, 'hubSynced', false),
                updated_at = now()
            WHERE id = $1
            "#,
        )
        .bind(routine.id)
        .bind(&seat.seat_id)
        .execute(&state.pool)
        .await?;
        match sync_routine_upsert_to_hub(state, member_id, project_id, routine, &seat.seat_id).await
        {
            Ok(_) => {
                set_routine_hub_synced(&state.pool, routine.id, true).await?;
                registered += 1;
            }
            Err(err) => warn!(
                project_id = %project_id,
                routine_id = %routine.id,
                error = ?err,
                "Re-registering project schedule failed; will retry on next list"
            ),
        }
    }
    Ok(registered)
}

fn hub_schedule_items(resp: &Value) -> Vec<Value> {
    resp.get("schedules")
        .or_else(|| resp.get("items"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Bring local project routines and Hub registrations back in line and return Hub's list.
pub(crate) async fn sync_project_schedules(
    state: &AppState,
    member_id: &str,
    user_bearer: Option<&str>,
    project_id: &str,
) -> ApiResult<Value> {
    let local = list_local_project_routines(&state.pool, project_id).await?;
    rebind_project_routines(state, &local).await;
    let local = list_local_project_routines(&state.pool, project_id).await?;
    retry_unsynced_project_routines(state, member_id, project_id, &local).await;

    let path = hub_paths::project_schedules(project_id);
    let hub_resp = state
        .enterprise
        .hub_client
        .get_project_json(&state.config, member_id, user_bearer, &path)
        .await?;
    match reregister_stale_project_routines(state, member_id, user_bearer, project_id, &hub_resp)
        .await
    {
        Ok(0) => Ok(hub_resp),
        Ok(_) => {
            state
                .enterprise
                .hub_client
                .get_project_json(&state.config, member_id, user_bearer, &path)
                .await
        }
        Err(err) => {
            warn!(project_id = %project_id, error = ?err, "Project schedule re-registration skipped");
            Ok(hub_resp)
        }
    }
}

// ============================================================================
// Desktop-Facing Project Schedule Endpoints (`Spec 024.1` Task 2.2)
// ============================================================================

/// `GET /api/enterprise/projects/{id}/schedules`
/// Retries any locally modified/deleted unsynced project schedules against Hub, then returns
/// Hub's project schedule list enriched with local routine details and `hubSynced` flags
/// (own entries sorted first).
pub async fn list_project_schedules(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let _ent_id = require_enterprise_projects(&state)?;
    let user_bearer = extract_user_enterprise_bearer(&headers);

    let hub_resp =
        sync_project_schedules(&state, &auth.user_id, user_bearer.as_deref(), &project_id).await?;

    let local_routines = list_local_project_routines(&state.pool, &project_id).await?;
    let local_map: HashMap<String, Routine> = local_routines
        .into_iter()
        .map(|r| (r.id.to_string(), r))
        .collect();

    let raw_items = hub_schedule_items(&hub_resp);

    let mut enriched: Vec<Value> = Vec::with_capacity(raw_items.len());
    for mut item in raw_items {
        let routine_ref = item
            .get("routineRef")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if let Some(local) = local_map.get(&routine_ref) {
            let meta = parse_project_routine_trigger_meta(&local.trigger_config);
            let hub_synced = meta.as_ref().is_none_or(|m| m.hub_synced);
            let pending_delete = meta.as_ref().is_some_and(|m| m.pending_delete);
            if let Some(obj) = item.as_object_mut() {
                obj.insert("ownedByMe".to_owned(), Value::Bool(true));
                obj.insert("hubSynced".to_owned(), Value::Bool(hub_synced));
                if pending_delete {
                    obj.insert("pendingDelete".to_owned(), Value::Bool(true));
                }
                if !hub_synced && !pending_delete {
                    obj.insert("name".to_owned(), Value::String(local.name.clone()));
                    obj.insert(
                        "promptSummary".to_owned(),
                        Value::String(build_prompt_summary(&local.prompt)),
                    );
                    if let Ok(sk) = schedule_kind_to_hub(local.schedule_kind) {
                        obj.insert(
                            "scheduleKind".to_owned(),
                            Value::String(sk.as_str().to_owned()),
                        );
                    }
                    obj.insert(
                        "cronExpression".to_owned(),
                        hub_cron_expression(local)
                            .map(Value::String)
                            .unwrap_or(Value::Null),
                    );
                    obj.insert(
                        "intervalSeconds".to_owned(),
                        local
                            .interval_seconds
                            .map(|v| json!(v))
                            .unwrap_or(Value::Null),
                    );
                    obj.insert(
                        "timezone".to_owned(),
                        local
                            .timezone
                            .clone()
                            .map(Value::String)
                            .unwrap_or(Value::Null),
                    );
                    obj.insert(
                        "nextRunAt".to_owned(),
                        local
                            .next_run_at
                            .map(|t| Value::String(t.to_rfc3339()))
                            .unwrap_or(Value::Null),
                    );
                    let hub_paused = obj
                        .get("status")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case("paused"));
                    if !hub_paused {
                        obj.insert(
                            "status".to_owned(),
                            Value::String(
                                if local.enabled { "enabled" } else { "disabled" }.to_owned(),
                            ),
                        );
                    }
                }
                obj.insert(
                    "localRoutine".to_owned(),
                    serde_json::to_value(local).unwrap_or(Value::Null),
                );
            }
        } else if let Some(obj) = item.as_object_mut() {
            obj.entry("hubSynced".to_owned())
                .or_insert(Value::Bool(true));
        }
        enriched.push(item);
    }

    // Own schedules always appear first while preserving relative ordering within groups
    enriched.sort_by_key(|item| {
        !item
            .get("ownedByMe")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    });

    Ok(Json(json!({
        "projectId": project_id,
        "schedules": enriched,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProjectScheduleRequest {
    pub slug: Option<String>,
    pub name: String,
    pub prompt: String,
    pub schedule_kind: String,
    pub cron_expression: Option<String>,
    #[serde(alias = "cronExpressions")]
    pub schedules: Option<Vec<String>>,
    pub interval_seconds: Option<i32>,
    pub timezone_mode: Option<String>,
    pub timezone: Option<String>,
    pub enabled: Option<bool>,
    /// Explicitly accepted and ignored: project schedules ALWAYS bind to the instance primary bot.
    #[serde(default)]
    pub bot_id: Option<Value>,
    /// Explicitly accepted and ignored: project schedules ALWAYS execute via the instance primary bot.
    #[serde(default)]
    pub executor_bot_id: Option<Value>,
}

/// `POST /api/enterprise/projects/{id}/schedules`
/// Creates a local routine bound strictly to this instance's primary bot and local project channel
/// (ignoring any client-supplied `botId`), registers it on Hub (`PUT`), and rolls back the local
/// routine if Hub registration fails.
pub async fn create_project_schedule(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Json(req): Json<CreateProjectScheduleRequest>,
) -> ApiResult<Response> {
    let ent_id = require_enterprise_projects(&state)?;
    let _ = (&req.bot_id, &req.executor_bot_id);

    if req.name.trim().is_empty() || req.prompt.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "Routine name and prompt are required",
        ));
    }
    let schedule_kind: RoutineScheduleKind = req.schedule_kind.parse()?;
    let _ = schedule_kind_to_hub(schedule_kind)?;

    let collab_repo = Spec011CollabRepo::new(state.pool.clone());
    let binding = collab_repo
        .get_channel_binding_by_project_id(&ent_id, &project_id)
        .await?
        .ok_or_else(|| {
            ApiError::conflict(
                "project_channel_not_linked",
                "Local project group chat channel is not linked yet; open the project first",
            )
        })?;

    let user_bearer = extract_user_enterprise_bearer(&headers);
    let seat = resolve_instance_seat_from_hub(
        &state,
        &auth.user_id,
        user_bearer.as_deref(),
        None,
        &project_id,
    )
    .await?;

    let seat_bot_uuid = seat
        .bot_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let primary_bot_id = if let Some(bid) = seat_bot_uuid {
        let b = Spec005BotRepo::new(state.pool.clone())
            .get_bot(bid)
            .await?
            .ok_or_else(|| {
                ApiError::conflict(
                    ERR_PRIMARY_BOT_REQUIRED,
                    "Bound project seat bot was not found on this instance",
                )
            })?;
        if b.owner_user_id != auth.user_id
            || b.space_type != botseat_core::enums::SpaceType::Enterprise
            || !b.is_active()
        {
            return Err(ApiError::conflict(
                ERR_PRIMARY_BOT_REQUIRED,
                "Bound project seat bot is not an active enterprise bot owned by this user",
            ));
        }
        b.id
    } else {
        collab_repo
            .find_active_enterprise_primary_bot(Some(&auth.user_id))
            .await?
            .map(|(id, _, _, _)| id)
            .ok_or_else(|| {
                ApiError::conflict(
                    ERR_PRIMARY_BOT_REQUIRED,
                    "No active enterprise bot is available on this instance",
                )
            })?
    };

    let cal_repo = Spec005CalendarRepo::new(state.pool.clone());
    let owner_tz = cal_repo.effective_owner_time_zone(&auth.user_id).await?;
    let effective_tz = match req
        .timezone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(tz) => {
            if !cal_repo.validate_iana_timezone(tz).await? {
                return Err(ApiError::bad_request(
                    "invalid_time_zone",
                    format!("Invalid IANA timezone '{tz}'"),
                ));
            }
            tz.to_owned()
        }
        None => owner_tz,
    };

    let mut trigger_config = json!({
        "projectId": project_id,
        "seatId": seat.seat_id,
        "hubSynced": true,
    });
    let (cron_expr, interval_secs, next_run_at) = match schedule_kind {
        RoutineScheduleKind::Cron => {
            let exprs: Vec<String> = if let Some(list) = req.schedules {
                list
            } else if let Some(single) = req.cron_expression.clone() {
                vec![single]
            } else {
                return Err(ApiError::bad_request(
                    "invalid_cron_schedules",
                    "Cron routine requires cronExpression or schedules",
                ));
            };
            let now_local = cal_repo
                .utc_to_local_naive(Utc::now(), &effective_tz)
                .await?;
            let parsed = validate_cron_schedules(&exprs, now_local)?;
            let next_utc = match compute_next_cron_naive(&parsed, now_local) {
                Some(nl) => Some(cal_repo.local_naive_to_utc(nl, &effective_tz).await?),
                None => None,
            };
            if let Some(obj) = trigger_config.as_object_mut() {
                obj.insert("schedules".to_owned(), json!(exprs));
            }
            (Some(exprs[0].clone()), None, next_utc)
        }
        RoutineScheduleKind::Interval => {
            let secs = validate_interval_seconds(req.interval_seconds.unwrap_or(0))?;
            (
                None,
                Some(secs),
                Some(Utc::now() + Duration::seconds(i64::from(secs))),
            )
        }
        RoutineScheduleKind::Event => unreachable!("validated above"),
    };

    let base_slug = req
        .slug
        .filter(|s| !s.trim().is_empty())
        .map(|s| normalize_routine_slug(&s, new_uuid_v7()))
        .unwrap_or_else(|| normalize_routine_slug(&req.name, new_uuid_v7()));
    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    let slug = deduplicate_bot_routine_slug(&r_repo, Some(primary_bot_id), &base_slug).await?;
    let enabled = req.enabled.unwrap_or(true);

    let routine = r_repo
        .create_routine(&CreateRoutineInput {
            bot_id: Some(primary_bot_id),
            channel_id: Some(binding.channel_id),
            executor_bot_id: Some(primary_bot_id),
            slug,
            name: req.name.trim().to_owned(),
            prompt: req.prompt,
            schedule_kind,
            cron_expression: cron_expr,
            interval_seconds: interval_secs,
            timezone_mode: req.timezone_mode.unwrap_or_else(|| "user".to_owned()),
            timezone: Some(effective_tz),
            trigger_config,
            enabled,
            next_run_at,
        })
        .await?;

    // Register to Hub as the owning instance; on ANY Hub failure, roll back the local routine.
    let hub_resp = match sync_routine_upsert_to_hub(
        &state,
        &auth.user_id,
        &project_id,
        &routine,
        &seat.seat_id,
    )
    .await
    {
        Ok(resp) => resp,
        Err(err) => {
            if let Err(rb_err) = r_repo.delete_routine(routine.id).await {
                warn!(
                    project_id = %project_id,
                    routine_id = %routine.id,
                    error = %rb_err,
                    "Failed rolling back local project routine after Hub registration failure"
                );
            }
            return Err(err);
        }
    };

    emit_project_schedule_changed(
        &state,
        &project_id,
        Some(&seat.seat_id),
        &routine.id.to_string(),
        "upserted",
    )
    .await;

    let schedule_val = hub_resp.get("schedule").cloned().unwrap_or(hub_resp);
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "schedule": schedule_val,
            "routine": routine,
            "hubSynced": true,
        })),
    )
        .into_response())
}

/// `GET /api/enterprise/projects/{id}/schedules/{routine_id}`
/// For own routines returns local routine detail + executions (+ optional Hub summary);
/// for other members' schedules returns Hub's read-only summary.
pub async fn get_project_schedule(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path((project_id, routine_id_raw)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let _ent_id = require_enterprise_projects(&state)?;
    let user_bearer = extract_user_enterprise_bearer(&headers);

    if let Ok(uuid) = Uuid::parse_str(routine_id_raw.trim()) {
        let r_repo = Spec005RoutineRepo::new(state.pool.clone());
        if let Some(routine) = r_repo.get_routine(uuid).await?
            && let Some(meta) = parse_project_routine_trigger_meta(&routine.trigger_config)
            && meta.project_id == project_id
        {
            if let Some(bid) = routine.bot_id.or(routine.executor_bot_id) {
                let _ = load_owned_bot(&state, &auth, bid).await?;
            }
            let executions = r_repo.list_executions(routine.id, 20).await?;
            let hub_schedule = match state
                .enterprise
                .hub_client
                .get_project_json(
                    &state.config,
                    &auth.user_id,
                    user_bearer.as_deref(),
                    &hub_paths::project_schedules(&project_id),
                )
                .await
            {
                Ok(resp) => resp
                    .get("schedules")
                    .or_else(|| resp.get("items"))
                    .and_then(Value::as_array)
                    .and_then(|items| {
                        items
                            .iter()
                            .find(|it| {
                                it.get("routineRef").and_then(Value::as_str)
                                    == Some(routine_id_raw.trim())
                            })
                            .cloned()
                    }),
                Err(_) => None,
            };
            return Ok(Json(json!({
                "ownedByMe": true,
                "hubSynced": meta.hub_synced,
                "pendingDelete": meta.pending_delete,
                "routine": routine,
                "executions": executions,
                "schedule": hub_schedule,
            })));
        }
    }

    // Not a local routine: look up read-only summary from Hub
    let hub_resp = state
        .enterprise
        .hub_client
        .get_project_json(
            &state.config,
            &auth.user_id,
            user_bearer.as_deref(),
            &hub_paths::project_schedules(&project_id),
        )
        .await?;
    let target = routine_id_raw.trim();
    let matched = hub_resp
        .get("schedules")
        .or_else(|| hub_resp.get("items"))
        .and_then(Value::as_array)
        .and_then(|items| {
            items.iter().find(|it| {
                it.get("routineRef").and_then(Value::as_str) == Some(target)
                    || it.get("scheduleId").and_then(Value::as_str) == Some(target)
            })
        })
        .cloned()
        .ok_or_else(|| ApiError::not_found("routine_not_found", "Project schedule not found"))?;

    Ok(Json(json!({
        "ownedByMe": false,
        "hubSynced": true,
        "schedule": matched,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchProjectScheduleRequest {
    pub expected_revision: Option<i32>,
    pub name: Option<String>,
    pub prompt: Option<String>,
    pub schedule_kind: Option<String>,
    pub cron_expression: Option<String>,
    #[serde(alias = "cronExpressions")]
    pub schedules: Option<Vec<String>>,
    pub interval_seconds: Option<i32>,
    pub timezone_mode: Option<String>,
    pub timezone: Option<String>,
    pub enabled: Option<bool>,
}

/// `PATCH /api/enterprise/projects/{id}/schedules/{routine_id}`
/// Updates the local routine first, then syncs to Hub (`PUT`). On Hub failure, keeps the local
/// update with `hubSynced = false` so the next list retries automatically.
pub async fn patch_project_schedule(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path((project_id, routine_id_raw)): Path<(String, String)>,
    Json(req): Json<PatchProjectScheduleRequest>,
) -> ApiResult<Json<Value>> {
    let _ent_id = require_enterprise_projects(&state)?;
    let (existing, meta) =
        verify_owned_project_routine(&state, &auth, &project_id, &routine_id_raw).await?;
    if meta.pending_delete {
        return Err(ApiError::conflict(
            "routine_pending_delete",
            "Cannot edit a project schedule that is pending deletion",
        ));
    }

    let cal_repo = Spec005CalendarRepo::new(state.pool.clone());
    let owner_tz = cal_repo.effective_owner_time_zone(&auth.user_id).await?;
    let validated_tz = match req
        .timezone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(tz) => {
            if !cal_repo.validate_iana_timezone(tz).await? {
                return Err(ApiError::bad_request(
                    "invalid_time_zone",
                    format!("Invalid IANA timezone '{tz}'"),
                ));
            }
            Some(tz.to_owned())
        }
        None => None,
    };
    let effective_tz = validated_tz
        .clone()
        .or_else(|| existing.timezone.clone())
        .unwrap_or(owner_tz);

    let new_schedule_kind = match req.schedule_kind.as_deref() {
        Some(sk) => {
            let parsed: RoutineScheduleKind = sk.parse()?;
            let _ = schedule_kind_to_hub(parsed)?;
            Some(parsed)
        }
        None => None,
    };
    let effective_kind = new_schedule_kind.unwrap_or(existing.schedule_kind);

    let mut merged_trigger_cfg = existing.trigger_config.clone();
    if let Some(obj) = merged_trigger_cfg.as_object_mut() {
        obj.insert("projectId".to_owned(), Value::String(project_id.clone()));
        if let Some(ref sid) = meta.seat_id {
            obj.insert("seatId".to_owned(), Value::String(sid.clone()));
        }
        obj.insert("hubSynced".to_owned(), Value::Bool(false));
    }

    let schedule_changed = new_schedule_kind.is_some()
        || req.schedules.is_some()
        || req.cron_expression.is_some()
        || req.interval_seconds.is_some()
        || validated_tz.is_some();

    let mut patch_cron: Option<Option<String>> = None;
    let mut patch_interval: Option<Option<i32>> = None;
    let mut patch_next_run: Option<Option<chrono::DateTime<Utc>>> = None;

    if schedule_changed {
        match effective_kind {
            RoutineScheduleKind::Cron => {
                let exprs: Vec<String> = if let Some(list) = req.schedules {
                    list
                } else if let Some(single) = req.cron_expression {
                    vec![single]
                } else {
                    let mut existing_exprs: Vec<String> = merged_trigger_cfg
                        .get("schedules")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    if existing_exprs.is_empty()
                        && let Some(ref single) = existing.cron_expression
                    {
                        existing_exprs.push(single.clone());
                    }
                    existing_exprs
                };
                if exprs.is_empty() {
                    return Err(ApiError::bad_request(
                        "invalid_cron_schedules",
                        "Cron routine requires cronExpression or schedules",
                    ));
                }
                let now_local = cal_repo
                    .utc_to_local_naive(Utc::now(), &effective_tz)
                    .await?;
                let parsed = validate_cron_schedules(&exprs, now_local)?;
                let next_utc = match compute_next_cron_naive(&parsed, now_local) {
                    Some(nl) => Some(cal_repo.local_naive_to_utc(nl, &effective_tz).await?),
                    None => None,
                };
                if let Some(obj) = merged_trigger_cfg.as_object_mut() {
                    obj.insert("schedules".to_owned(), json!(exprs));
                }
                patch_cron = Some(Some(exprs[0].clone()));
                patch_interval = Some(None);
                patch_next_run = Some(next_utc);
            }
            RoutineScheduleKind::Interval => {
                let secs = validate_interval_seconds(
                    req.interval_seconds
                        .or(existing.interval_seconds)
                        .unwrap_or(0),
                )?;
                patch_cron = Some(None);
                patch_interval = Some(Some(secs));
                patch_next_run = Some(Some(Utc::now() + Duration::seconds(i64::from(secs))));
            }
            RoutineScheduleKind::Event => unreachable!("rejected above"),
        }
    }

    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    let mut updated = r_repo
        .update_routine(
            existing.id,
            &UpdateRoutineInput {
                expected_revision: req.expected_revision,
                name: req.name.map(|n| n.trim().to_owned()),
                prompt: req.prompt,
                schedule_kind: new_schedule_kind,
                cron_expression: patch_cron,
                interval_seconds: patch_interval,
                timezone_mode: req.timezone_mode,
                timezone: validated_tz.map(Some),
                trigger_config: Some(merged_trigger_cfg),
                enabled: req.enabled,
                next_run_at: patch_next_run,
            },
        )
        .await?
        .ok_or_else(|| {
            ApiError::not_found("routine_not_found", "Project schedule routine not found")
        })?;

    let user_bearer = extract_user_enterprise_bearer(&headers);
    let seat_id = match meta.seat_id {
        Some(s) => s,
        None => resolve_instance_seat_from_hub(
            &state,
            &auth.user_id,
            user_bearer.as_deref(),
            None,
            &project_id,
        )
        .await
        .map(|s| s.seat_id)
        .unwrap_or_default(),
    };

    let sync_result = if seat_id.is_empty() {
        Err(ApiError::not_found(
            "project_seat_not_found",
            "No seatId associated with this project schedule",
        ))
    } else {
        sync_routine_upsert_to_hub(&state, &auth.user_id, &project_id, &updated, &seat_id).await
    };

    match sync_result {
        Ok(hub_resp) => {
            set_routine_hub_synced(&state.pool, updated.id, true).await?;
            if let Some(obj) = updated.trigger_config.as_object_mut() {
                obj.insert("hubSynced".to_owned(), Value::Bool(true));
            }
            emit_project_schedule_changed(
                &state,
                &project_id,
                Some(&seat_id),
                &updated.id.to_string(),
                "upserted",
            )
            .await;
            let schedule_val = hub_resp.get("schedule").cloned().unwrap_or(hub_resp);
            Ok(Json(json!({
                "schedule": schedule_val,
                "routine": updated,
                "hubSynced": true,
            })))
        }
        Err(err) => {
            let (code, msg) = api_error_code_and_message(&err);
            warn!(
                project_id = %project_id,
                routine_id = %updated.id,
                error_code = %code,
                error_message = %msg,
                "Hub sync failed after local project schedule edit; marked hubSynced=false"
            );
            emit_project_schedule_changed(
                &state,
                &project_id,
                (!seat_id.is_empty()).then_some(seat_id.as_str()),
                &updated.id.to_string(),
                "upserted",
            )
            .await;
            let fallback_view = routine_to_local_schedule_view(
                &project_id,
                &seat_id,
                &auth.user_id,
                &updated,
                false,
            );
            Ok(Json(json!({
                "schedule": fallback_view,
                "routine": updated,
                "hubSynced": false,
                "syncError": { "code": code, "message": msg },
            })))
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToggleProjectScheduleRequest {
    pub enabled: Option<bool>,
}

/// `POST /api/enterprise/projects/{id}/schedules/{routine_id}/toggle`
/// Toggles enabled/disabled locally first, then syncs to Hub (`PUT`). On Hub failure, keeps local
/// change with `hubSynced = false`.
pub async fn toggle_project_schedule(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path((project_id, routine_id_raw)): Path<(String, String)>,
    body: Option<Json<ToggleProjectScheduleRequest>>,
) -> ApiResult<Json<Value>> {
    let _ent_id = require_enterprise_projects(&state)?;
    let (existing, meta) =
        verify_owned_project_routine(&state, &auth, &project_id, &routine_id_raw).await?;
    if meta.pending_delete {
        return Err(ApiError::conflict(
            "routine_pending_delete",
            "Cannot toggle a project schedule that is pending deletion",
        ));
    }

    let target_enabled = body
        .and_then(|Json(b)| b.enabled)
        .unwrap_or(!existing.enabled);
    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    let mut updated = if target_enabled {
        let next_run = recompute_routine_next_run_at(&state.pool, &auth.user_id, &existing).await?;
        r_repo
            .set_routine_enabled_with_next_run(existing.id, true, Some(next_run))
            .await?
    } else {
        r_repo.set_routine_enabled(existing.id, false).await?
    }
    .ok_or_else(|| {
        ApiError::not_found("routine_not_found", "Project schedule routine not found")
    })?;

    set_routine_hub_synced(&state.pool, updated.id, false).await?;
    if let Some(obj) = updated.trigger_config.as_object_mut() {
        obj.insert("hubSynced".to_owned(), Value::Bool(false));
    }

    let _ = headers;
    let seat_id = meta.seat_id.clone().unwrap_or_default();
    let sync_result = if seat_id.is_empty() {
        Err(ApiError::not_found(
            "project_seat_not_found",
            "No seatId associated with this project schedule",
        ))
    } else {
        sync_routine_upsert_to_hub(&state, &auth.user_id, &project_id, &updated, &seat_id).await
    };

    match sync_result {
        Ok(hub_resp) => {
            set_routine_hub_synced(&state.pool, updated.id, true).await?;
            if let Some(obj) = updated.trigger_config.as_object_mut() {
                obj.insert("hubSynced".to_owned(), Value::Bool(true));
            }
            emit_project_schedule_changed(
                &state,
                &project_id,
                Some(&seat_id),
                &updated.id.to_string(),
                "upserted",
            )
            .await;
            let schedule_val = hub_resp.get("schedule").cloned().unwrap_or(hub_resp);
            Ok(Json(json!({
                "schedule": schedule_val,
                "routine": updated,
                "hubSynced": true,
            })))
        }
        Err(err) => {
            let (code, msg) = api_error_code_and_message(&err);
            warn!(
                project_id = %project_id,
                routine_id = %updated.id,
                error_code = %code,
                error_message = %msg,
                "Hub sync failed after local project schedule toggle; marked hubSynced=false"
            );
            emit_project_schedule_changed(
                &state,
                &project_id,
                (!seat_id.is_empty()).then_some(seat_id.as_str()),
                &updated.id.to_string(),
                "upserted",
            )
            .await;
            let fallback_view = routine_to_local_schedule_view(
                &project_id,
                &seat_id,
                &auth.user_id,
                &updated,
                false,
            );
            Ok(Json(json!({
                "schedule": fallback_view,
                "routine": updated,
                "hubSynced": false,
                "syncError": { "code": code, "message": msg },
            })))
        }
    }
}

/// `DELETE /api/enterprise/projects/{id}/schedules/{routine_id}`
/// Disables and marks local routine pending deletion first, then calls Hub `DELETE`.
/// On Hub success (or 404), removes the local routine; on Hub failure, keeps local routine
/// disabled with `hubSynced = false` and `pendingDelete = true` to retry on the next list.
pub async fn delete_project_schedule(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    _headers: HeaderMap,
    Path((project_id, routine_id_raw)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let _ent_id = require_enterprise_projects(&state)?;
    let (existing, meta) =
        verify_owned_project_routine(&state, &auth, &project_id, &routine_id_raw).await?;

    let _ = mark_routine_pending_delete(&state.pool, existing.id).await?;
    let seat_res = resolve_routine_seat_id(
        &state,
        &auth.user_id,
        &project_id,
        &existing,
        meta.seat_id.as_deref(),
    )
    .await;
    let hub_res = match seat_res {
        Ok(ref sid) => {
            delete_routine_from_hub(&state, &auth.user_id, &project_id, &existing, sid).await
        }
        Err(err) => Err(err),
    };

    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    match hub_res {
        Ok(_) => {
            let _ = r_repo.delete_routine(existing.id).await?;
            emit_project_schedule_changed(
                &state,
                &project_id,
                meta.seat_id.as_deref(),
                &existing.id.to_string(),
                "deleted",
            )
            .await;
            Ok(Json(json!({
                "ok": true,
                "routineId": existing.id,
                "hubSynced": true,
            })))
        }
        Err(err) if is_hub_not_found(&err) => {
            let _ = r_repo.delete_routine(existing.id).await?;
            emit_project_schedule_changed(
                &state,
                &project_id,
                meta.seat_id.as_deref(),
                &existing.id.to_string(),
                "deleted",
            )
            .await;
            Ok(Json(json!({
                "ok": true,
                "routineId": existing.id,
                "hubSynced": true,
            })))
        }
        Err(err) => {
            let (code, msg) = api_error_code_and_message(&err);
            warn!(
                project_id = %project_id,
                routine_id = %existing.id,
                error_code = %code,
                error_message = %msg,
                "Hub DELETE failed for project schedule; kept local routine pending deletion with hubSynced=false"
            );
            emit_project_schedule_changed(
                &state,
                &project_id,
                meta.seat_id.as_deref(),
                &existing.id.to_string(),
                "deleted",
            )
            .await;
            Ok(Json(json!({
                "ok": true,
                "routineId": existing.id,
                "hubSynced": false,
                "pendingDelete": true,
                "syncError": { "code": code, "message": msg },
            })))
        }
    }
}

/// `POST /api/enterprise/projects/{id}/schedules/{routine_id}/test-run`
/// Queues an immediate local test execution for an owned project schedule.
pub async fn test_run_project_schedule(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((project_id, routine_id_raw)): Path<(String, String)>,
) -> ApiResult<Response> {
    let _ent_id = require_enterprise_projects(&state)?;
    let (existing, meta) =
        verify_owned_project_routine(&state, &auth, &project_id, &routine_id_raw).await?;
    if meta.pending_delete {
        return Err(ApiError::conflict(
            "routine_pending_delete",
            "Cannot run a project schedule that is pending deletion",
        ));
    }

    let r_repo = Spec005RoutineRepo::new(state.pool.clone());
    let exec = r_repo
        .trigger_routine_execution(
            existing.id,
            RoutineExecutionKind::Test,
            None,
            Some(Utc::now()),
            None,
        )
        .await?;
    state.wakeup.notify();

    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "accepted": true,
            "routineId": existing.id,
            "execution": exec,
        })),
    )
        .into_response())
}

// ============================================================================
// Internal Worker Endpoints: Execution Gate & Run Status Reporting
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalCheckProjectScheduleGateRequest {
    pub bot_id: Uuid,
    #[serde(default)]
    pub seat_id: Option<String>,
}

/// `POST /api/internal/enterprise/projects/{id}/schedules/{routine_id}/check-gate`
/// Fail-Closed pre-execution check invoked by `AutomationQueueHandler` before executing any
/// project routine: verifies enterprise mode, runtime policy active, primary bot active, project
/// not archived, Hub reachable, and seat `AUTHORIZED`.
pub async fn internal_check_project_schedule_gate(
    State(state): State<AppState>,
    Path((project_id, _routine_id)): Path<(String, String)>,
    Json(req): Json<InternalCheckProjectScheduleGateRequest>,
) -> ApiResult<Json<Value>> {
    if !state.config.is_enterprise() {
        return Ok(Json(json!({
            "allowed": false,
            "skipStatus": ProjectScheduleRunStatus::SkippedPaused.as_str(),
            "seatId": req.seat_id,
            "reason": "enterprise_disabled",
        })));
    }
    if state.enterprise_policy.policy_state() != SpacePolicyState::Active {
        return Ok(Json(json!({
            "allowed": false,
            "skipStatus": ProjectScheduleRunStatus::SkippedPaused.as_str(),
            "seatId": req.seat_id,
            "reason": "enterprise_policy_paused",
        })));
    }

    let bot = match Spec005BotRepo::new(state.pool.clone())
        .get_bot(req.bot_id)
        .await?
    {
        Some(b) => b,
        None => {
            return Ok(Json(json!({
                "allowed": false,
                "skipStatus": ProjectScheduleRunStatus::SkippedPaused.as_str(),
                "seatId": req.seat_id,
                "reason": "bot_not_found",
            })));
        }
    };
    if bot.space_type != SpaceType::Enterprise
        || !bot.is_primary
        || bot.status != BotStatus::Active
        || bot.enterprise_lifecycle != EnterpriseLifecycle::Active
    {
        return Ok(Json(json!({
            "allowed": false,
            "skipStatus": ProjectScheduleRunStatus::SkippedUnauthorized.as_str(),
            "seatId": req.seat_id,
            "reason": "primary_bot_inactive_or_non_primary",
        })));
    }

    let ent_id = state
        .config
        .space_env
        .enterprise_id
        .as_deref()
        .unwrap_or("enterprise");
    let collab_repo = Spec011CollabRepo::new(state.pool.clone());
    if let Some(binding) = collab_repo
        .get_channel_binding_by_project_id(ent_id, &project_id)
        .await?
        && let Some(meta) = collab_repo.get_channel_metadata(binding.channel_id).await?
        && meta
            .get("projectStatus")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("ARCHIVED"))
    {
        return Ok(Json(json!({
            "allowed": false,
            "skipStatus": ProjectScheduleRunStatus::SkippedPaused.as_str(),
            "seatId": req.seat_id,
            "reason": "project_archived",
        })));
    }

    match resolve_instance_seat_from_hub(
        &state,
        &bot.owner_user_id,
        None,
        Some(&bot.id.to_string()),
        &project_id,
    )
    .await
    {
        Ok(seat) => {
            if seat.status.eq_ignore_ascii_case("AUTHORIZED") {
                Ok(Json(json!({
                    "allowed": true,
                    "skipStatus": Value::Null,
                    "seatId": seat.seat_id,
                    "reason": Value::Null,
                })))
            } else {
                Ok(Json(json!({
                    "allowed": false,
                    "skipStatus": ProjectScheduleRunStatus::SkippedUnauthorized.as_str(),
                    "seatId": seat.seat_id,
                    "reason": format!("seat_status_{}", seat.status.to_ascii_lowercase()),
                })))
            }
        }
        Err(ApiError::Custom {
            status: StatusCode::NOT_FOUND | StatusCode::FORBIDDEN,
            code,
            ..
        }) => Ok(Json(json!({
            "allowed": false,
            "skipStatus": ProjectScheduleRunStatus::SkippedUnauthorized.as_str(),
            "seatId": req.seat_id,
            "reason": code,
        }))),
        Err(err) => {
            let (code, _) = api_error_code_and_message(&err);
            Ok(Json(json!({
                "allowed": false,
                "skipStatus": ProjectScheduleRunStatus::SkippedPaused.as_str(),
                "seatId": req.seat_id,
                "reason": code,
            })))
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InternalReportProjectScheduleRunRequest {
    pub bot_id: Uuid,
    pub seat_id: String,
    pub status: ProjectScheduleRunStatus,
    #[serde(default)]
    pub ran_at: Option<String>,
    #[serde(default)]
    pub next_run_at: Option<String>,
}

/// `POST /api/internal/enterprise/projects/{id}/schedules/{routine_id}/report-run`
/// Forwards project routine execution outcome (`succeeded`, `failed`, `skipped_unauthorized`,
/// `skipped_paused`) to Hub `POST /api/v1/projects/{id}/schedules/{routineRef}/runs`.
pub async fn internal_report_project_schedule_run(
    State(state): State<AppState>,
    Path((project_id, routine_id)): Path<(String, String)>,
    Json(req): Json<InternalReportProjectScheduleRunRequest>,
) -> ApiResult<Json<Value>> {
    let _ent_id = require_enterprise_projects(&state)?;
    let bot = Spec005BotRepo::new(state.pool.clone())
        .get_bot(req.bot_id)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;
    let report = ProjectScheduleRunReport {
        seat_id: req.seat_id,
        status: req.status,
        ran_at: req.ran_at.or_else(|| Some(Utc::now().to_rfc3339())),
        next_run_at: req.next_run_at,
    };
    let body = serde_json::to_value(&report).unwrap_or_else(|_| json!({}));
    let path = hub_paths::project_schedule_runs(&project_id, &routine_id);
    let bot_id_text = bot.id.to_string();
    let post_report = || {
        state
            .enterprise
            .hub_client
            .post_project_json_as_primary_bot(
                &state.config,
                &bot.owner_user_id,
                &bot_id_text,
                &path,
                &body,
                None,
            )
    };
    let resp = match post_report().await {
        Err(err) if is_hub_not_found(&err) => {
            let routine = match Uuid::parse_str(&routine_id) {
                Ok(id) => {
                    Spec005RoutineRepo::new(state.pool.clone())
                        .get_routine(id)
                        .await?
                }
                Err(_) => None,
            };
            let Some(routine) = routine.filter(|r| {
                parse_project_routine_trigger_meta(&r.trigger_config)
                    .is_some_and(|m| m.project_id == project_id && !m.pending_delete)
            }) else {
                return Err(err);
            };
            sync_routine_upsert_to_hub(
                &state,
                &bot.owner_user_id,
                &project_id,
                &routine,
                &report.seat_id,
            )
            .await?;
            set_routine_hub_synced(&state.pool, routine.id, true).await?;
            post_report().await?
        }
        other => other?,
    };
    Ok(Json(json!({
        "reported": true,
        "hub": resp,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_meta_round_trip_and_prompt_summary_truncation() {
        let cfg = json!({
            "projectId": "proj-1",
            "seatId": "seat-1",
            "hubSynced": false,
            "pendingDelete": true
        });
        let meta = parse_project_routine_trigger_meta(&cfg).expect("parse meta");
        assert_eq!(meta.project_id, "proj-1");
        assert_eq!(meta.seat_id.as_deref(), Some("seat-1"));
        assert!(!meta.hub_synced);
        assert!(meta.pending_delete);

        assert!(parse_project_routine_trigger_meta(&json!({})).is_none());

        let short = build_prompt_summary("  Hello\n  world  ");
        assert_eq!(short, "Hello world");

        let long_cn = "项目日报".repeat(80);
        let summary = build_prompt_summary(&long_cn);
        assert!(summary.ends_with('…'));
        assert_eq!(summary.chars().count(), PROMPT_SUMMARY_MAX_CHARS + 1);
    }
}
