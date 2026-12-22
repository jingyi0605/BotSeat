//! Aggregated activity list (`/api/v0/activity`), tracked request detail/stop,
//! needs-me queue (`/api/v0/needs-me`), and plugin-work endpoints (`FP-023`).

use botseat_core::event_topics;
use botseat_core::models::NewEvent;
use botseat_db::EventLogRepo;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginWorkQuery {
    pub request_run_id: Option<Uuid>,
    pub outcome_id: Option<Uuid>,
    pub bot_id: Option<Uuid>,
    #[allow(dead_code)]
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
    let recent_hours = query.recent_hours.unwrap_or(24).clamp(1, 720);
    let include_all = query.include_all.unwrap_or(false);
    let is_enterprise = state.config.is_enterprise();
    let known = load_known_secrets(&state.pool, &state.config.auth_secret).await;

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
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "botId": r.try_get::<Uuid, _>("bot_id")?,
                "botName": mask_line(&bot_name, MAX_TITLE_CHARS, &known),
                "channelId": r.try_get::<Option<Uuid>, _>("channel_id")?,
                "origin": r.try_get::<String, _>("origin")?,
                "status": r.try_get::<String, _>("status")?,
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

    let plugin_work_rows = sqlx::query(
        r#"
        SELECT id, connection_id, external_id, bot_id, state, attention, summary, updated_at
        FROM plugin_work_items
        WHERE ($1::uuid IS NULL OR bot_id = $1)
        ORDER BY updated_at DESC
        LIMIT 50
        "#,
    )
    .bind(query.bot_id)
    .fetch_all(&state.pool)
    .await?;

    let plugin_work: Vec<Value> = plugin_work_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "connectionId": r.try_get::<Uuid, _>("connection_id")?,
                "externalId": r.try_get::<String, _>("external_id")?,
                "botId": r.try_get::<Option<Uuid>, _>("bot_id")?,
                "state": r.try_get::<String, _>("state")?,
                "attention": r.try_get::<Option<String>, _>("attention")?,
                "summary": r.try_get::<Value, _>("summary")?,
                "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    Ok(json!({
        "items": items,
        "outcomeDigests": outcome_digests,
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

    // 3. Zone `review` (priority 2): pending contract revisions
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
        let ts: DateTime<Utc> = r.try_get("created_at")?;
        let title: String = r.try_get("title")?;
        items.push((
            2,
            ts,
            json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "zone": "review",
                "kind": "contract_review",
                "botId": r.try_get::<Option<Uuid>, _>("lead_bot_id")?,
                "title": mask_line(&title, MAX_TITLE_CHARS, &known),
                "waitingSince": ts.to_rfc3339(),
            }),
        ));
    }

    items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let sorted: Vec<Value> = items.into_iter().map(|(_, _, v)| v).collect();

    Ok(json!({
        "items": sorted,
        "approvals": approvals,
        "todos": [],
    }))
}

/// `GET /api/v0/plugin-work`
pub async fn get_plugin_work(state: &AppState, query: &PluginWorkQuery) -> ApiResult<Value> {
    if query.request_run_id.is_none() && query.outcome_id.is_none() && query.bot_id.is_none() {
        return Err(ApiError::bad_request(
            "invalid_query_parameter",
            "Specify requestRunId or outcomeId",
        ));
    }

    let rows = sqlx::query(
        r#"
        SELECT id, connection_id, external_id, agent_type, bot_id, state, attention, summary, updated_at, created_at
        FROM plugin_work_items
        WHERE ($1::uuid IS NULL OR bot_id = $1)
          AND ($2::text IS NULL OR summary->>'requestRunId' = $2)
          AND ($3::text IS NULL OR summary->>'outcomeId' = $3)
        ORDER BY updated_at DESC
        LIMIT 100
        "#,
    )
    .bind(query.bot_id)
    .bind(query.request_run_id.map(|u| u.to_string()))
    .bind(query.outcome_id.map(|u| u.to_string()))
    .fetch_all(&state.pool)
    .await?;

    let items: Vec<Value> = rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "connectionId": r.try_get::<Uuid, _>("connection_id")?,
                "externalId": r.try_get::<String, _>("external_id")?,
                "agentType": r.try_get::<Option<String>, _>("agent_type")?,
                "botId": r.try_get::<Option<Uuid>, _>("bot_id")?,
                "state": r.try_get::<String, _>("state")?,
                "attention": r.try_get::<Option<String>, _>("attention")?,
                "summary": r.try_get::<Value, _>("summary")?,
                "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at")?,
                "createdAt": r.try_get::<DateTime<Utc>, _>("created_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    Ok(json!({ "items": items }))
}

/// `POST /api/v0/plugin-work/:workId/acknowledge`
pub async fn acknowledge_plugin_work(
    state: &AppState,
    work_id: Uuid,
    revision: u32,
) -> ApiResult<Value> {
    let mut tx = state.pool.begin().await?;
    let updated = sqlx::query(
        r#"
        UPDATE plugin_work_items
        SET summary = jsonb_set(COALESCE(summary, '{}'::jsonb), '{acknowledgedRevision}', to_jsonb($2::int)),
            attention = NULL,
            updated_at = now()
        WHERE id = $1
        RETURNING id
        "#,
    )
    .bind(work_id)
    .bind(revision as i32)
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
