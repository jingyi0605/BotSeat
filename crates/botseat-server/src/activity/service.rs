//! Aggregated activity list (`/api/v0/activity`), tracked request detail/stop,
//! needs-me queue (`/api/v0/needs-me`), and plugin-work endpoints (`FP-023`).

use botseat_core::enums::{OutcomeKind, SettingsNamespace, WorkItemExecutorType};
use botseat_core::event_topics;
use botseat_core::models::NewEvent;
use botseat_core::task_overview::{
    OutcomeTodoAttention, OutcomeTodoUpcomingReason, TaskPolicy, TodoScheduleInput,
    derive_outcome_todo_attention, derive_outcome_todo_display_state, derive_outcome_todo_upcoming,
    derive_request_display_state, derive_work_item_display_state, is_overdue, urgency_rank,
};
use botseat_db::{EventLogRepo, IdentityRepo};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use std::collections::HashSet;
use uuid::Uuid;

use crate::activity::mask::{MAX_DETAIL_CHARS, MAX_TITLE_CHARS, load_known_secrets, mask_line};
use crate::activity::panel::assert_bot_ownership;
use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityQuery {
    pub bot_id: Option<Uuid>,
    pub include_all: Option<bool>,
    pub recent_hours: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginWorkQuery {
    pub request_run_id: Option<Uuid>,
    pub outcome_id: Option<Uuid>,
    pub bot_id: Option<Uuid>,
    pub include_all: Option<bool>,
    #[allow(dead_code)]
    pub recent_hours: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct AcknowledgePluginWorkRequest {
    pub revision: u32,
}

/// `GET /api/v0/activity`
pub async fn get_activity_summary(
    state: &AppState,
    auth: &AuthContext,
    query: &ActivityQuery,
) -> ApiResult<Value> {
    let policy = load_tasks_policy(state).await;
    let recent_hours = query
        .recent_hours
        .unwrap_or(policy.recent_completed_hours)
        .clamp(policy.min_recent_hours, policy.max_recent_hours);
    let include_all = query.include_all.unwrap_or(false);
    let is_enterprise = state.config.is_enterprise();
    let known = load_known_secrets(&state.pool, &state.config.auth_secret).await;
    let now = Utc::now();

    let run_rows = sqlx::query(
        r#"
        SELECT r.id, r.bot_id, b.name AS bot_name, r.channel_id, r.origin, r.status,
               r.request_progress, r.error, r.started_at, r.created_at, r.updated_at
        FROM runs r
        INNER JOIN bots b ON b.id = r.bot_id
        WHERE b.archived_at IS NULL
          AND ($1::uuid IS NULL OR r.bot_id = $1)
          AND (NOT $2 OR (b.owner_user_id = $3 AND b.enterprise_lifecycle = 'active'))
          AND (
              $4 = true
              OR r.status IN ('queued', 'running', 'failed')
              OR r.updated_at >= now() - make_interval(hours => $5)
          )
        ORDER BY r.updated_at DESC
        LIMIT 100
        "#,
    )
    .bind(query.bot_id)
    .bind(is_enterprise)
    .bind(&auth.user_id)
    .bind(include_all)
    .bind(recent_hours as i32)
    .fetch_all(&state.pool)
    .await?;

    let items: Vec<Value> = run_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            let bot_name: String = r.try_get("bot_name")?;
            let err_opt: Option<String> = r.try_get("error")?;
            let st: String = r.try_get("status")?;
            let display_state = derive_request_display_state(&st, false);
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "botId": r.try_get::<Uuid, _>("bot_id")?,
                "botName": mask_line(&bot_name, MAX_TITLE_CHARS, &known),
                "channelId": r.try_get::<Option<Uuid>, _>("channel_id")?,
                "origin": r.try_get::<String, _>("origin")?,
                "status": st,
                "displayState": display_state,
                "requestProgress": r.try_get::<Option<Value>, _>("request_progress")?,
                "error": err_opt.map(|e| mask_line(&e, MAX_DETAIL_CHARS, &known)),
                "startedAt": r.try_get::<Option<DateTime<Utc>>, _>("started_at")?,
                "createdAt": r.try_get::<DateTime<Utc>, _>("created_at")?,
                "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    let outcome_rows = sqlx::query(
        r#"
        SELECT id, title, status, urgency, due_at, updated_at
        FROM outcomes
        WHERE archived_at IS NULL
          AND ($1::uuid IS NULL OR lead_bot_id = $1)
          AND (NOT $2 OR owner_id = $3)
        ORDER BY updated_at DESC
        LIMIT 25
        "#,
    )
    .bind(query.bot_id)
    .bind(is_enterprise)
    .bind(&auth.user_id)
    .fetch_all(&state.pool)
    .await?;

    let outcome_digests: Vec<Value> = outcome_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            let title: String = r.try_get("title")?;
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "title": mask_line(&title, MAX_TITLE_CHARS, &known),
                "status": r.try_get::<String, _>("status")?,
                "urgency": r.try_get::<String, _>("urgency")?,
                "dueAt": r.try_get::<Option<DateTime<Utc>>, _>("due_at")?,
                "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    let upcoming_rows = sqlx::query(
        r#"
        SELECT id, bot_id, name, next_run_at
        FROM routines
        WHERE enabled = true
          AND next_run_at IS NOT NULL
          AND ($1::uuid IS NULL OR bot_id = $1)
        ORDER BY next_run_at ASC
        LIMIT 25
        "#,
    )
    .bind(query.bot_id)
    .fetch_all(&state.pool)
    .await?;

    let upcoming: Vec<Value> = upcoming_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            let name: String = r.try_get("name")?;
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "botId": r.try_get::<Option<Uuid>, _>("bot_id")?,
                "name": mask_line(&name, MAX_TITLE_CHARS, &known),
                "nextRunAt": r.try_get::<Option<DateTime<Utc>>, _>("next_run_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    let plugin_work = visible_plugin_work(
        state,
        auth,
        &PluginWorkQuery {
            bot_id: query.bot_id,
            ..Default::default()
        },
        50,
        Some(&known),
    )
    .await?;

    // Derived Outcome work items (read-time only; never writes derived displayState back to DB)
    let wi_rows = sqlx::query(
        r#"
        SELECT wi.id, wi.outcome_id, wi.plan_key, wi.bot_id, wi.executor_type, wi.title,
               wi.status, wi.status_reason, wi.depends_on, wi.scheduled_at, wi.updated_at,
               o.due_at AS outcome_due_at,
               EXISTS (
                   SELECT 1
                   FROM jsonb_array_elements_text(COALESCE(wi.depends_on, '[]'::jsonb)) AS dep(key)
                   INNER JOIN outcome_work_items dep_wi
                       ON dep_wi.contract_revision_id = wi.contract_revision_id
                      AND dep_wi.plan_key = dep.key
                   WHERE dep_wi.status NOT IN ('completed', 'accepted')
               ) AS has_unfinished_dep
        FROM outcome_work_items wi
        INNER JOIN outcomes o ON o.id = wi.outcome_id
        WHERE o.archived_at IS NULL
          AND ($1::uuid IS NULL OR wi.bot_id = $1)
          AND (NOT $2 OR o.owner_id = $3)
          AND (
              $4 = true
              OR wi.status NOT IN ('completed', 'accepted', 'cancelled')
              OR wi.updated_at >= now() - make_interval(hours => $5)
          )
        ORDER BY wi.updated_at DESC
        LIMIT 50
        "#,
    )
    .bind(query.bot_id)
    .bind(is_enterprise)
    .bind(&auth.user_id)
    .bind(include_all)
    .bind(recent_hours as i32)
    .fetch_all(&state.pool)
    .await?;

    let outcome_work_items: Vec<Value> = wi_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            let exec_str: String = r.try_get("executor_type")?;
            let exec_type: WorkItemExecutorType =
                exec_str.parse().unwrap_or(WorkItemExecutorType::Agent);
            let status: String = r.try_get("status")?;
            let reason: Option<String> = r.try_get("status_reason")?;
            let sched: Option<DateTime<Utc>> = r.try_get("scheduled_at")?;
            let due: Option<DateTime<Utc>> = r.try_get("outcome_due_at")?;
            let has_dep: bool = r.try_get("has_unfinished_dep")?;
            let title: String = r.try_get("title")?;
            let display_state = derive_work_item_display_state(
                exec_type,
                &status,
                reason.as_deref(),
                sched,
                has_dep,
                now,
            );
            let finished = matches!(status.as_str(), "completed" | "accepted" | "cancelled");
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "outcomeId": r.try_get::<Uuid, _>("outcome_id")?,
                "planKey": r.try_get::<String, _>("plan_key")?,
                "botId": r.try_get::<Option<Uuid>, _>("bot_id")?,
                "executorType": exec_type.as_str(),
                "title": mask_line(&title, MAX_TITLE_CHARS, &known),
                "status": status,
                "displayState": display_state,
                "scheduledAt": sched,
                "isOverdue": is_overdue(due, finished, now),
                "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    Ok(json!({
        "items": items,
        "outcomeDigests": outcome_digests,
        "outcomeWorkItems": outcome_work_items,
        "upcoming": upcoming,
        "pluginWork": plugin_work,
        "truncated": false,
    }))
}

/// `GET /api/v0/activity/requests/:requestRunId`
pub async fn get_activity_request(
    state: &AppState,
    auth: &AuthContext,
    request_run_id: Uuid,
) -> ApiResult<Value> {
    let row = sqlx::query(
        r#"
        SELECT id, bot_id, channel_id, origin, status, request_progress, error,
               started_at, completed_at, created_at, updated_at
        FROM runs
        WHERE id = $1
        "#,
    )
    .bind(request_run_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("request_not_found", "Tracked request not found"))?;

    let bot_id: Uuid = row.try_get("bot_id")?;
    assert_bot_ownership(state, auth, bot_id).await?;
    let known = load_known_secrets(&state.pool, &state.config.auth_secret).await;
    let err_opt: Option<String> = row.try_get("error")?;

    Ok(json!({
        "id": row.try_get::<Uuid, _>("id")?,
        "botId": bot_id,
        "channelId": row.try_get::<Option<Uuid>, _>("channel_id")?,
        "origin": row.try_get::<String, _>("origin")?,
        "status": row.try_get::<String, _>("status")?,
        "requestProgress": row.try_get::<Option<Value>, _>("request_progress")?,
        "error": err_opt.map(|e| mask_line(&e, MAX_DETAIL_CHARS, &known)),
        "startedAt": row.try_get::<Option<DateTime<Utc>>, _>("started_at")?,
        "completedAt": row.try_get::<Option<DateTime<Utc>>, _>("completed_at")?,
        "createdAt": row.try_get::<DateTime<Utc>, _>("created_at")?,
        "updatedAt": row.try_get::<DateTime<Utc>, _>("updated_at")?,
    }))
}

/// `POST /api/v0/activity/requests/:requestRunId/stop`
pub async fn stop_activity_request(
    state: &AppState,
    auth: &AuthContext,
    request_run_id: Uuid,
) -> ApiResult<Value> {
    let row = sqlx::query("SELECT bot_id FROM runs WHERE id = $1")
        .bind(request_run_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("request_not_found", "Tracked request not found"))?;
    let bot_id: Uuid = row.try_get("bot_id")?;
    assert_bot_ownership(state, auth, bot_id).await?;

    let mut tx = state.pool.begin().await?;
    sqlx::query(
        r#"
        UPDATE runs
        SET status = CASE WHEN status IN ('queued', 'running') THEN 'cancelled' ELSE status END,
            request_next_check_at = NULL,
            completed_at = COALESCE(completed_at, now()),
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(request_run_id)
    .execute(&mut *tx)
    .await?;

    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::REQUEST_STOPPED.to_owned(),
            entity_id: Some(request_run_id.to_string()),
            payload: json!({
                "requestRunId": request_run_id,
                "botId": bot_id,
            }),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();

    Ok(json!({ "ok": true, "id": request_run_id, "status": "stopped" }))
}

/// `GET /api/v0/needs-me` — sorted by zone priority (`exception > blocked > review`), then earliest wait time.
pub async fn get_needs_me(state: &AppState, auth: &AuthContext) -> ApiResult<Value> {
    let is_enterprise = state.config.is_enterprise();
    let known = load_known_secrets(&state.pool, &state.config.auth_secret).await;
    let mut items: Vec<(u8, DateTime<Utc>, Value)> = Vec::new();

    // 1. Zone `exception` (priority 0): failed runs
    let failed_runs = sqlx::query(
        r#"
        SELECT r.id, r.bot_id, b.name AS bot_name, r.error, r.updated_at
        FROM runs r
        INNER JOIN bots b ON b.id = r.bot_id
        WHERE r.status = 'failed'
          AND b.archived_at IS NULL
          AND COALESCE((r.result_summary->>'panelDismissed')::boolean, false) = false
          AND (NOT $1 OR (b.owner_user_id = $2 AND b.enterprise_lifecycle = 'active'))
        ORDER BY r.updated_at ASC
        LIMIT 50
        "#,
    )
    .bind(is_enterprise)
    .bind(&auth.user_id)
    .fetch_all(&state.pool)
    .await?;

    for r in failed_runs {
        let ts: DateTime<Utc> = r.try_get("updated_at")?;
        let bot_name: String = r.try_get("bot_name")?;
        let err_msg: Option<String> = r.try_get("error")?;
        items.push((
            0,
            ts,
            json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "zone": "exception",
                "kind": "failed_run",
                "botId": r.try_get::<Uuid, _>("bot_id")?,
                "title": mask_line(&bot_name, MAX_TITLE_CHARS, &known),
                "detail": mask_line(err_msg.as_deref().unwrap_or("Run failed"), MAX_DETAIL_CHARS, &known),
                "waitingSince": ts.to_rfc3339(),
            }),
        ));
    }

    // 2. Zone `blocked` (priority 1): pending approvals & open outcome decisions
    let approval_rows = sqlx::query(
        r#"
        SELECT ar.id, ar.kind, ar.bot_id, ar.request_payload, ar.created_at
        FROM approval_requests ar
        LEFT JOIN bots b ON b.id = ar.bot_id
        LEFT JOIN runs r ON r.id = ar.run_id
        WHERE ar.status IN ('pending', 'approval_pending', 'verification_pending')
          AND (ar.expires_at IS NULL OR ar.expires_at > now())
          AND (r.id IS NULL OR r.status <> 'cancelled')
          AND (NOT $1 OR (ar.owner_user_id = $2 AND (b.id IS NULL OR (b.owner_user_id = $2 AND b.enterprise_lifecycle = 'active'))))
        ORDER BY ar.created_at ASC
        LIMIT 50
        "#,
    )
    .bind(is_enterprise)
    .bind(&auth.user_id)
    .fetch_all(&state.pool)
    .await?;

    let mut approvals = Vec::new();
    for r in approval_rows {
        let ts: DateTime<Utc> = r.try_get("created_at")?;
        let payload: Value = r.try_get("request_payload")?;
        let title = payload
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Approval required");
        let entry = json!({
            "id": r.try_get::<Uuid, _>("id")?,
            "zone": "blocked",
            "kind": r.try_get::<String, _>("kind")?,
            "botId": r.try_get::<Option<Uuid>, _>("bot_id")?,
            "title": mask_line(title, MAX_TITLE_CHARS, &known),
            "waitingSince": ts.to_rfc3339(),
        });
        approvals.push(entry.clone());
        items.push((1, ts, entry));
    }

    // 2b. Zone `blocked` (priority 1): open Outcome decisions & pending human action cards
    let decision_rows = sqlx::query(
        r#"
        SELECT d.id, d.outcome_id, d.reason_code, d.problem_summary, o.title, o.lead_bot_id, d.created_at
        FROM outcome_decisions d
        INNER JOIN outcomes o ON o.id = d.outcome_id
        WHERE d.status IN ('open', 'presented')
          AND (d.expires_at IS NULL OR d.expires_at > now())
          AND o.archived_at IS NULL
          AND o.owner_id = $1
        ORDER BY d.created_at ASC
        LIMIT 50
        "#,
    )
    .bind(&auth.user_id)
    .fetch_all(&state.pool)
    .await?;

    let mut seen_ids: HashSet<Uuid> = items
        .iter()
        .filter_map(|(_, _, v)| {
            v.get("id")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
        })
        .collect();

    for r in decision_rows {
        let id: Uuid = r.try_get("id")?;
        if !seen_ids.insert(id) {
            continue;
        }
        let ts: DateTime<Utc> = r.try_get("created_at")?;
        let title: String = r.try_get("title")?;
        let problem: Option<String> = r.try_get("problem_summary")?;
        let reason: String = r.try_get("reason_code")?;
        items.push((
            1,
            ts,
            json!({
                "id": id,
                "zone": "blocked",
                "kind": "outcome_decision",
                "outcomeId": r.try_get::<Uuid, _>("outcome_id")?,
                "botId": r.try_get::<Option<Uuid>, _>("lead_bot_id")?,
                "title": mask_line(&title, MAX_TITLE_CHARS, &known),
                "detail": mask_line(problem.as_deref().unwrap_or(&reason), MAX_DETAIL_CHARS, &known),
                "waitingSince": ts.to_rfc3339(),
            }),
        ));
    }

    let human_card_rows = sqlx::query(
        r#"
        SELECT wi.id, wi.outcome_id, wi.title, hc.purpose, o.lead_bot_id, wi.created_at
        FROM outcome_work_items wi
        INNER JOIN outcomes o ON o.id = wi.outcome_id
        LEFT JOIN outcome_human_action_cards hc ON hc.work_item_id = wi.id
        WHERE wi.executor_type = 'human'
          AND wi.status NOT IN ('accepted', 'cancelled')
          AND o.archived_at IS NULL
          AND o.owner_id = $1
        ORDER BY wi.created_at ASC
        LIMIT 50
        "#,
    )
    .bind(&auth.user_id)
    .fetch_all(&state.pool)
    .await?;

    for r in human_card_rows {
        let id: Uuid = r.try_get("id")?;
        if !seen_ids.insert(id) {
            continue;
        }
        let ts: DateTime<Utc> = r.try_get("created_at")?;
        let title: String = r.try_get("title")?;
        let purpose: Option<String> = r.try_get("purpose")?;
        items.push((
            1,
            ts,
            json!({
                "id": id,
                "zone": "blocked",
                "kind": "human_action",
                "outcomeId": r.try_get::<Uuid, _>("outcome_id")?,
                "botId": r.try_get::<Option<Uuid>, _>("lead_bot_id")?,
                "title": mask_line(&title, MAX_TITLE_CHARS, &known),
                "detail": mask_line(purpose.as_deref().unwrap_or(""), MAX_DETAIL_CHARS, &known),
                "waitingSince": ts.to_rfc3339(),
            }),
        ));
    }

    // 3. Zone `review` (priority 2): pending contract revisions & review_pending outcomes
    let review_rows = sqlx::query(
        r#"
        SELECT ocr.id, o.title, o.lead_bot_id, ocr.created_at
        FROM outcome_contract_revisions ocr
        INNER JOIN outcomes o ON o.id = ocr.outcome_id
        WHERE ocr.status = 'pending_approval'
          AND o.archived_at IS NULL
          AND (NOT $1 OR o.owner_id = $2)
        ORDER BY ocr.created_at ASC
        LIMIT 50
        "#,
    )
    .bind(is_enterprise)
    .bind(&auth.user_id)
    .fetch_all(&state.pool)
    .await?;

    for r in review_rows {
        let id: Uuid = r.try_get("id")?;
        if !seen_ids.insert(id) {
            continue;
        }
        let ts: DateTime<Utc> = r.try_get("created_at")?;
        let title: String = r.try_get("title")?;
        items.push((
            2,
            ts,
            json!({
                "id": id,
                "zone": "review",
                "kind": "contract_review",
                "botId": r.try_get::<Option<Uuid>, _>("lead_bot_id")?,
                "title": mask_line(&title, MAX_TITLE_CHARS, &known),
                "waitingSince": ts.to_rfc3339(),
            }),
        ));
    }

    let accept_rows = sqlx::query(
        r#"
        SELECT id, title, lead_bot_id, updated_at
        FROM outcomes
        WHERE status = 'review_pending'
          AND archived_at IS NULL
          AND owner_id = $1
        ORDER BY updated_at ASC
        LIMIT 50
        "#,
    )
    .bind(&auth.user_id)
    .fetch_all(&state.pool)
    .await?;

    for r in accept_rows {
        let id: Uuid = r.try_get("id")?;
        if !seen_ids.insert(id) {
            continue;
        }
        let ts: DateTime<Utc> = r.try_get("updated_at")?;
        let title: String = r.try_get("title")?;
        items.push((
            2,
            ts,
            json!({
                "id": id,
                "zone": "review",
                "kind": "outcome_acceptance",
                "outcomeId": id,
                "botId": r.try_get::<Option<Uuid>, _>("lead_bot_id")?,
                "title": mask_line(&title, MAX_TITLE_CHARS, &known),
                "waitingSince": ts.to_rfc3339(),
            }),
        ));
    }

    items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let sorted: Vec<Value> = items.into_iter().map(|(_, _, v)| v).collect();

    // 4. Read-time derived `todos`, `upcomingTodos`, and `todoDigest` (`FP-044` Req 7.2)
    let policy = load_tasks_policy(state).await;
    let now = Utc::now();
    let todo_rows = sqlx::query(
        r#"
        SELECT id, kind, status, urgency, title, due_at, metadata, updated_at
        FROM outcomes
        WHERE owner_id = $1
          AND archived_at IS NULL
          AND kind IN ('todo', 'scheduled_once')
          AND status NOT IN ('accepted', 'cancelled')
        ORDER BY updated_at DESC
        LIMIT 200
        "#,
    )
    .bind(&auth.user_id)
    .fetch_all(&state.pool)
    .await?;

    let mut todos_ranked: Vec<(u8, u8, DateTime<Utc>, Value)> = Vec::new();
    let mut upcoming_ranked: Vec<(u8, DateTime<Utc>, u8, Value)> = Vec::new();
    let mut overdue_count = 0usize;
    let mut today_count = 0usize;
    let mut follow_up_count = 0usize;
    let mut suggested_count = 0usize;

    for r in todo_rows {
        let id: Uuid = r.try_get("id")?;
        let kind_str: String = r.try_get("kind")?;
        let kind: OutcomeKind = kind_str.parse().unwrap_or(OutcomeKind::Todo);
        let status: String = r.try_get("status")?;
        let urgency: String = r.try_get("urgency")?;
        let title: String = r.try_get("title")?;
        let due_at: Option<DateTime<Utc>> = r.try_get("due_at")?;
        let metadata: Value = r.try_get("metadata")?;
        let updated_at: DateTime<Utc> = r.try_get("updated_at")?;

        let scheduled_at = metadata
            .get("scheduledAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc));
        let prepare_at = metadata
            .get("prepareAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc));
        let follow_up_at = metadata
            .get("followUpAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc));
        let snooze_until = metadata
            .get("snoozeUntil")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.with_timezone(&Utc));

        if kind == OutcomeKind::Todo
            && let Some(att) =
                derive_outcome_todo_attention(&status, due_at, follow_up_at, snooze_until, now, 0)
        {
            match att {
                OutcomeTodoAttention::Overdue => overdue_count += 1,
                OutcomeTodoAttention::Today => today_count += 1,
                OutcomeTodoAttention::FollowUp => follow_up_count += 1,
                OutcomeTodoAttention::Suggested => suggested_count += 1,
            }
            let display = derive_outcome_todo_display_state(
                &status,
                due_at,
                follow_up_at,
                snooze_until,
                now,
                0,
            );
            let sort_ts = due_at.or(follow_up_at).unwrap_or(updated_at);
            todos_ranked.push((
                att.priority_rank(),
                urgency_rank(&urgency),
                sort_ts,
                json!({
                    "id": id,
                    "kind": kind.as_str(),
                    "title": mask_line(&title, MAX_TITLE_CHARS, &known),
                    "status": status,
                    "displayState": display,
                    "attention": att,
                    "urgency": urgency,
                    "dueAt": due_at,
                    "followUpAt": follow_up_at,
                }),
            ));
        }

        if let Some(up) = derive_outcome_todo_upcoming(
            &TodoScheduleInput {
                kind,
                status: &status,
                due_at,
                scheduled_at,
                prepare_at,
                follow_up_at,
            },
            now,
            policy,
        ) {
            let top_pin = if up.reason == OutcomeTodoUpcomingReason::PrepareNow {
                0
            } else {
                1
            };
            upcoming_ranked.push((
                top_pin,
                up.target_at,
                up.reason.priority_rank(),
                json!({
                    "id": id,
                    "kind": kind.as_str(),
                    "title": mask_line(&title, MAX_TITLE_CHARS, &known),
                    "status": status,
                    "reason": up.reason,
                    "targetAt": up.target_at,
                    "urgency": urgency,
                }),
            ));
        }
    }

    todos_ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    upcoming_ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let todos: Vec<Value> = todos_ranked.into_iter().map(|(_, _, _, v)| v).collect();
    let upcoming_todos: Vec<Value> = upcoming_ranked.into_iter().map(|(_, _, _, v)| v).collect();

    Ok(json!({
        "items": sorted,
        "approvals": approvals,
        "todos": todos,
        "upcomingTodos": upcoming_todos,
        "todoDigest": {
            "overdue": overdue_count,
            "today": today_count,
            "followUp": follow_up_count,
            "suggested": suggested_count,
            "upcoming": upcoming_todos.len(),
        },
    }))
}

async fn load_tasks_policy(state: &AppState) -> TaskPolicy {
    let repo = IdentityRepo::new(state.pool.clone());
    match repo.get_setting(SettingsNamespace::Tasks).await {
        Ok(Some(s)) => TaskPolicy::from_setting_value(Some(&s.value)),
        _ => TaskPolicy::default(),
    }
}

/// `GET /api/v0/plugin-work`
pub async fn get_plugin_work(
    state: &AppState,
    auth: &AuthContext,
    query: &PluginWorkQuery,
) -> ApiResult<Value> {
    if !query.include_all.unwrap_or(false)
        && query.request_run_id.is_none()
        && query.outcome_id.is_none()
        && query.bot_id.is_none()
    {
        return Err(ApiError::bad_request(
            "invalid_query_parameter",
            "Specify requestRunId, outcomeId, botId or includeAll",
        ));
    }
    let items = visible_plugin_work(state, auth, query, 100, None).await?;
    Ok(json!({ "items": items }))
}

async fn owns_external_work(state: &AppState, auth: &AuthContext) -> ApiResult<bool> {
    if state.config.is_enterprise() {
        return Ok(false);
    }
    Ok(IdentityRepo::new(state.pool.clone())
        .get_local_owner()
        .await?
        .is_some_and(|owner| owner.id == auth.user_id))
}

// The trusted Bot attribution comes from local invocations, never from the external title or scope.
async fn visible_plugin_work(
    state: &AppState,
    auth: &AuthContext,
    query: &PluginWorkQuery,
    limit: i64,
    known: Option<&[String]>,
) -> ApiResult<Vec<Value>> {
    let rows = sqlx::query(
        r#"
        SELECT w.*, c.plugin_key
        FROM plugin_work_items w
        JOIN plugin_connections c ON c.id = w.connection_id
        LEFT JOIN bots b ON b.id = w.bot_id
        WHERE ((w.bot_id IS NULL AND $7) OR (b.owner_user_id = $1 AND b.archived_at IS NULL AND b.status <> 'archived'
          AND (b.space_type <> 'enterprise' OR (b.enterprise_lifecycle = 'active'
               AND ($2::int IS NULL OR b.ownership_epoch = $2)))))
          AND ($3::uuid IS NULL OR w.bot_id = $3)
          AND ($4::text IS NULL OR w.summary->>'requestRunId' = $4)
          AND ($5::text IS NULL OR w.summary->>'outcomeId' = $5)
        ORDER BY (w.attention IS NOT NULL) DESC, (w.state = 'working') DESC, w.updated_at DESC, w.id
        LIMIT $6
        "#,
    )
    .bind(&auth.user_id)
    .bind(auth.actor_ownership_epoch)
    .bind(query.bot_id)
    .bind(query.request_run_id.map(|u| u.to_string()))
    .bind(query.outcome_id.map(|u| u.to_string()))
    .bind(limit)
    .bind(owns_external_work(state,auth).await?)
    .fetch_all(&state.pool)
    .await?;

    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let loaded;
    let known = match known {
        Some(known) => known,
        None => {
            loaded = load_known_secrets(&state.pool, &state.config.auth_secret).await;
            &loaded
        }
    };
    let items = rows.iter().map(|r| -> Result<Value, sqlx::Error> {
        let summary:Value = r.try_get("summary")?;
        let text = |key:&str, limit| summary[key].as_str().map(|value|mask_line(value,limit,known));
        Ok(json!({
            "id": r.try_get::<Uuid, _>("id")?,
            "connectionId": r.try_get::<Uuid, _>("connection_id")?,
            "plugin":r.try_get::<String,_>("plugin_key")?,
            "externalId": r.try_get::<String, _>("external_id")?,
            "agentType": r.try_get::<Option<String>, _>("agent_type")?.map(|s|mask_line(&s,MAX_TITLE_CHARS,known)),
            "botId": r.try_get::<Option<Uuid>, _>("bot_id")?,
            "state": r.try_get::<String, _>("state")?,
            "attention": r.try_get::<Option<String>, _>("attention")?,
            "summary":{
                "title":text("title",MAX_TITLE_CHARS),
                "workspace":text("workspace",MAX_TITLE_CHARS).or_else(||text("scopeId",MAX_TITLE_CHARS)),
                "needsMeVisible":summary["needsMeVisible"].as_bool(),
                "detail":text("detail",MAX_DETAIL_CHARS),
                "revision":summary["revision"].as_u64(),
                "acknowledgedRevision":summary["acknowledgedRevision"].as_u64(),
                "requestRunId":summary["requestRunId"],
                "outcomeId":summary["outcomeId"],
                "attribution":summary["attribution"],
                "agentIconDataUrl":summary["agentIconDataUrl"],
            },
            "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at")?,
            "createdAt": r.try_get::<DateTime<Utc>, _>("created_at")?,
        }))
    }).collect::<Result<_,_>>()?;
    Ok(items)
}

/// `POST /api/v0/plugin-work/:workId/acknowledge`
pub async fn acknowledge_plugin_work(
    state: &AppState,
    auth: &AuthContext,
    work_id: Uuid,
    revision: u32,
) -> ApiResult<Value> {
    let external = owns_external_work(state, auth).await?;
    let mut tx = state.pool.begin().await?;
    let updated = sqlx::query(
        r#"
        UPDATE plugin_work_items w
        SET summary = jsonb_set(w.summary, '{acknowledgedRevision}', to_jsonb($2::bigint)),
            attention = NULL
        WHERE w.id = $1 AND ((w.bot_id IS NULL AND $5) OR EXISTS (
          SELECT 1 FROM bots b WHERE b.id = w.bot_id AND b.owner_user_id = $3 AND b.archived_at IS NULL AND b.status <> 'archived'
          AND (b.space_type <> 'enterprise' OR (b.enterprise_lifecycle = 'active'
               AND ($4::int IS NULL OR b.ownership_epoch = $4)))))
          AND w.summary->'revision' = to_jsonb($2::bigint) AND w.attention IS NOT NULL
        RETURNING w.id
        "#,
    )
    .bind(work_id)
    .bind(i64::from(revision))
    .bind(&auth.user_id)
    .bind(auth.actor_ownership_epoch)
    .bind(external)
    .fetch_optional(&mut *tx)
    .await?;

    if updated.is_none() {
        return Err(ApiError::not_found(
            "plugin_work_not_found",
            "Plugin work item not found",
        ));
    }

    EventLogRepo::append_in_tx(
        &mut tx,
        &NewEvent {
            topic: event_topics::PLUGIN_WORK_CHANGED.to_owned(),
            entity_id: Some(work_id.to_string()),
            payload: json!({
                "workId": work_id,
                "acknowledgedRevision": revision,
            }),
        },
    )
    .await?;
    tx.commit().await?;
    state.wakeup.notify();

    Ok(json!({
        "ok": true,
        "id": work_id,
        "revision": revision,
    }))
}
