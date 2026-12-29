//! Three-layer read-only Activity Status Panel projections (Overview / Single Bot / Task Detail),
//! task dismissal, and approval execution with Enterprise Bot ownership enforcement (`FP-023`).
//! Strictly zero new database tables — projects directly from `bots`, `runs`, `run_items`,
//! `routines`, `outcomes`, `outcome_contract_revisions`, and `approval_requests`.

use botseat_core::{EnterpriseLifecycle, OwnershipGuard};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::activity::PanelApprovalAction;
use crate::activity::mask::{
    MAX_COMMAND_CHARS, MAX_DETAIL_CHARS, MAX_OUTPUT_CHARS, MAX_TITLE_CHARS, load_known_secrets,
    mask_bounded, mask_line,
};
use crate::auth::AuthContext;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

const MAX_OPS_PER_TASK: usize = 200;

/// Headline status priority: `waiting_approval > failed > running > queued > submitted > idle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelHeadlineStatus {
    Idle = 0,
    Submitted = 1,
    Queued = 2,
    Running = 3,
    Failed = 4,
    WaitingApproval = 5,
}

impl PanelHeadlineStatus {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Submitted => "submitted",
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Failed => "failed",
            Self::WaitingApproval => "waiting_approval",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeadlineParams {
    pub pending_approvals: u32,
    pub waiting_tasks: u32,
    pub running: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelBotSummary {
    pub bot_id: Uuid,
    pub name: String,
    pub headline_status: PanelHeadlineStatus,
    pub headline_text: String,
    pub headline_params: HeadlineParams,
    pub since_at: String,
    pub pending_approvals: u32,
    pub waiting_tasks: u32,
    pub running_count: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelTaskSummary {
    pub id: Uuid,
    pub bot_id: Uuid,
    pub status: String,
    pub title: String,
    pub detail: String,
    pub unresolved: bool,
    pub started_at: String,
    pub updated_at: String,
    /// Run origin (`user`, `group`, `greeting`, `a2a`, `routine`, ...) for client-side labels.
    pub origin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelOp {
    pub id: Uuid,
    pub sequence: i32,
    pub kind: String,
    pub status: String,
    pub title: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat_count: Option<u32>,
    pub created_at: String,
    /// Settle time for finished ops (absent while still running).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Masked, bounded tool arguments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_truncated: Option<bool>,
}

/// Derive a panel task's headline status from run status & active approval presence.
pub fn derive_panel_task_status(
    run_status: &str,
    has_pending_approval: bool,
) -> PanelHeadlineStatus {
    if has_pending_approval && !matches!(run_status, "cancelled") {
        return PanelHeadlineStatus::WaitingApproval;
    }
    match run_status {
        "failed" | "interrupted" => PanelHeadlineStatus::Failed,
        "running" => PanelHeadlineStatus::Running,
        "queued" => PanelHeadlineStatus::Queued,
        "completed" => PanelHeadlineStatus::Submitted,
        _ => PanelHeadlineStatus::Idle,
    }
}

/// Enforce enterprise single-owner / lifecycle / epoch guard on a bot row.
pub async fn assert_bot_ownership(
    state: &AppState,
    auth: &AuthContext,
    bot_id: Uuid,
) -> ApiResult<()> {
    let row = sqlx::query(
        r#"
        SELECT owner_user_id, space_type, enterprise_lifecycle, ownership_epoch, archived_at
        FROM bots
        WHERE id = $1
        "#,
    )
    .bind(bot_id)
    .fetch_optional(&state.pool)
    .await?;

    let Some(r) = row else {
        return Err(ApiError::not_found("bot_not_found", "Bot not found"));
    };

    let owner_user_id: String = r.try_get("owner_user_id")?;
    let space_type: String = r.try_get("space_type")?;
    let lifecycle_str: String = r.try_get("enterprise_lifecycle")?;
    let bot_epoch: i32 = r.try_get("ownership_epoch")?;

    if state.config.is_enterprise() || space_type == "enterprise" {
        let lifecycle: EnterpriseLifecycle =
            lifecycle_str.parse().unwrap_or(EnterpriseLifecycle::Active);
        let actor_epoch = auth.actor_ownership_epoch.unwrap_or(bot_epoch);
        match OwnershipGuard::check_bot_owner(
            &auth.user_id,
            &owner_user_id,
            actor_epoch,
            bot_epoch,
            lifecycle,
        ) {
            Ok(()) => Ok(()),
            Err(err) => {
                // Spec 004 §3.3.6 / req 7.4: non-owner / stale epoch / frozen / transferred all return 403
                Err(ApiError::forbidden(err.code(), err.message()))
            }
        }
    } else {
        Ok(())
    }
}

/// Layer 1: `GET /api/v0/activity/panel`
pub async fn build_panel_overview(state: &AppState, auth: &AuthContext) -> ApiResult<Value> {
    let known = load_known_secrets(&state.pool, &state.config.auth_secret).await;

    let bot_rows = if state.config.is_enterprise() {
        sqlx::query(
            r#"
            SELECT id, name, updated_at
            FROM bots
            WHERE archived_at IS NULL
              AND status <> 'archived'
              AND owner_user_id = $1
              AND enterprise_lifecycle = 'active'
            ORDER BY created_at ASC
            "#,
        )
        .bind(&auth.user_id)
        .fetch_all(&state.pool)
        .await?
    } else {
        sqlx::query(
            r#"
            SELECT id, name, updated_at
            FROM bots
            WHERE archived_at IS NULL
              AND status <> 'archived'
            ORDER BY created_at ASC
            "#,
        )
        .fetch_all(&state.pool)
        .await?
    };

    let mut summaries = Vec::with_capacity(bot_rows.len());
    let mut global_pending_approvals = 0u32;
    let mut global_waiting_tasks = 0u32;

    for row in bot_rows {
        let bot_id: Uuid = row.try_get("id")?;
        let raw_name: String = row.try_get("name")?;
        let updated_at: DateTime<Utc> = row.try_get("updated_at")?;
        let summary = summarize_bot(&state.pool, bot_id, &raw_name, updated_at, &known).await?;
        global_pending_approvals += summary.pending_approvals;
        global_waiting_tasks += summary.waiting_tasks;
        summaries.push(summary);
    }

    // Sort highest headline status first, then earliest since_at
    summaries.sort_by(|a, b| {
        b.headline_status
            .cmp(&a.headline_status)
            .then_with(|| a.since_at.cmp(&b.since_at))
    });

    let pending_total = global_pending_approvals + global_waiting_tasks;
    Ok(json!({
        "global": {
            "pendingTotal": pending_total,
            "pendingApprovals": global_pending_approvals,
            "waitingTasks": global_waiting_tasks,
        },
        "bots": summaries,
        "generatedAt": Utc::now().to_rfc3339(),
        "truncated": false,
    }))
}

async fn summarize_bot(
    pool: &PgPool,
    bot_id: Uuid,
    raw_name: &str,
    fallback_time: DateTime<Utc>,
    known: &[String],
) -> ApiResult<PanelBotSummary> {
    // Pending approvals belonging to this bot whose run is NOT cancelled
    let approval_rows = sqlx::query(
        r#"
        SELECT ar.id, ar.created_at
        FROM approval_requests ar
        LEFT JOIN runs r ON r.id = ar.run_id
        WHERE ar.bot_id = $1
          AND ar.status IN ('pending', 'approval_pending', 'verification_pending')
          AND (ar.expires_at IS NULL OR ar.expires_at > now())
          AND (r.id IS NULL OR r.status <> 'cancelled')
        ORDER BY ar.created_at ASC
        "#,
    )
    .bind(bot_id)
    .fetch_all(pool)
    .await?;

    let pending_approvals = approval_rows.len() as u32;
    let earliest_approval_at: Option<DateTime<Utc>> = approval_rows
        .first()
        .and_then(|r| r.try_get("created_at").ok());

    let run_rows = sqlx::query(
        r#"
        SELECT id, status, started_at, created_at
        FROM runs
        WHERE bot_id = $1
          AND COALESCE((result_summary->>'panelDismissed')::boolean, false) = false
          AND (
              status IN ('queued', 'running', 'failed', 'interrupted')
              OR created_at > now() - interval '24 hours'
          )
        ORDER BY created_at ASC
        "#,
    )
    .bind(bot_id)
    .fetch_all(pool)
    .await?;

    let mut running_count = 0u32;
    let mut queued_count = 0u32;
    let mut failed_count = 0u32;
    let mut submitted_count = 0u32;
    let mut earliest_running: Option<DateTime<Utc>> = None;
    let mut earliest_queued: Option<DateTime<Utc>> = None;
    let mut earliest_failed: Option<DateTime<Utc>> = None;
    let mut earliest_submitted: Option<DateTime<Utc>> = None;

    for r in run_rows {
        let status: String = r.try_get("status")?;
        let started: DateTime<Utc> = r
            .try_get::<Option<DateTime<Utc>>, _>("started_at")?
            .unwrap_or_else(|| r.try_get("created_at").unwrap_or(fallback_time));
        match status.as_str() {
            "running" => {
                running_count += 1;
                earliest_running = Some(earliest_running.map_or(started, |cur| cur.min(started)));
            }
            "queued" => {
                queued_count += 1;
                earliest_queued = Some(earliest_queued.map_or(started, |cur| cur.min(started)));
            }
            "failed" | "interrupted" => {
                failed_count += 1;
                earliest_failed = Some(earliest_failed.map_or(started, |cur| cur.min(started)));
            }
            "completed" => {
                submitted_count += 1;
                earliest_submitted =
                    Some(earliest_submitted.map_or(started, |cur| cur.min(started)));
            }
            _ => {}
        }
    }

    let waiting_tasks = queued_count + failed_count;

    let (headline_status, headline_text, since_dt) = if pending_approvals > 0 {
        (
            PanelHeadlineStatus::WaitingApproval,
            format!("Waiting for approval ({pending_approvals})"),
            earliest_approval_at.unwrap_or(fallback_time),
        )
    } else if failed_count > 0 {
        (
            PanelHeadlineStatus::Failed,
            format!("Failed tasks ({failed_count})"),
            earliest_failed.unwrap_or(fallback_time),
        )
    } else if running_count > 0 {
        (
            PanelHeadlineStatus::Running,
            format!("Running ({running_count})"),
            earliest_running.unwrap_or(fallback_time),
        )
    } else if queued_count > 0 {
        (
            PanelHeadlineStatus::Queued,
            format!("Queued ({queued_count})"),
            earliest_queued.unwrap_or(fallback_time),
        )
    } else if submitted_count > 0 {
        (
            PanelHeadlineStatus::Submitted,
            "Completed recently".to_owned(),
            earliest_submitted.unwrap_or(fallback_time),
        )
    } else {
        (PanelHeadlineStatus::Idle, "Idle".to_owned(), fallback_time)
    };

    Ok(PanelBotSummary {
        bot_id,
        name: mask_line(raw_name, MAX_TITLE_CHARS, known),
        headline_status,
        headline_text: mask_line(&headline_text, MAX_TITLE_CHARS, known),
        headline_params: HeadlineParams {
            pending_approvals,
            waiting_tasks,
            running: running_count,
        },
        since_at: since_dt.to_rfc3339(),
        pending_approvals,
        waiting_tasks,
        running_count,
    })
}

enum RunScope<'a> {
    Bot(Uuid),
    Group(Uuid, &'a str),
}

struct PanelRuns {
    today: Vec<PanelTaskSummary>,
    earlier: Vec<PanelTaskSummary>,
    failed_since: Option<DateTime<Utc>>,
}

pub async fn build_panel_group_runs(
    state: &AppState,
    auth: &AuthContext,
    id: Uuid,
) -> ApiResult<Value> {
    let channel = botseat_db::Spec005ChatRepo::new(state.pool.clone())
        .verify_channel_access(id, &auth.user_id, auth.actor_ownership_epoch)
        .await?;
    if channel.kind != botseat_core::enums::ChannelKind::Group {
        return Err(ApiError::not_found("group_not_found", "Group not found"));
    }
    let known = load_known_secrets(&state.pool, &state.config.auth_secret).await;
    let tz = load_user_timezone(&state.pool, &auth.user_id).await;
    let runs = panel_runs(state, RunScope::Group(id, &auth.user_id), &tz, &known).await?;
    Ok(json!({"today": runs.today, "earlier": runs.earlier}))
}

async fn panel_runs(
    state: &AppState,
    scope: RunScope<'_>,
    user_tz: &str,
    known: &[String],
) -> ApiResult<PanelRuns> {
    let (bot_id, channel_id, owner_id) = match scope {
        RunScope::Bot(id) => (Some(id), None, None),
        RunScope::Group(id, owner) => (None, Some(id), Some(owner)),
    };
    // Tasks derived from `runs` (split into `today` vs `earlier` in user TZ via PG17; unresolved NEVER sink to `earlier`)
    let run_rows = sqlx::query(
        r#"
        SELECT r.id, r.bot_id, r.origin, r.status, r.error, r.result_summary, r.started_at, r.created_at,
               r.updated_at, r.channel_id, m.content AS trigger_text,
               ((r.updated_at AT TIME ZONE $2)::date >= (now() AT TIME ZONE $2)::date) AS is_today
        FROM runs r
        LEFT JOIN channel_messages m ON m.id = r.user_message_id
        WHERE (($1::uuid IS NOT NULL AND r.bot_id = $1)
               OR (r.channel_id = $3 AND EXISTS (
                   SELECT 1 FROM bots b WHERE b.id = r.bot_id AND b.owner_user_id = $4
                     AND b.ownership_epoch = r.ownership_epoch
               )))
          AND COALESCE((r.result_summary->>'panelDismissed')::boolean, false) = false
        ORDER BY r.updated_at DESC
        LIMIT 100
        "#,
    )
    .bind(bot_id)
    .bind(user_tz)
    .bind(channel_id)
    .bind(owner_id)
    .fetch_all(&state.pool)
    .await?;

    let mut today = Vec::new();
    let mut earlier = Vec::new();
    let mut failed_since: Option<DateTime<Utc>> = None;

    for r in run_rows {
        let id: Uuid = r.try_get("id")?;
        let origin: String = r.try_get("origin")?;
        let status: String = r.try_get("status")?;
        let error: Option<String> = r.try_get("error")?;
        let result_summary: Option<Value> = r.try_get("result_summary")?;
        let started_at: DateTime<Utc> = r
            .try_get::<Option<DateTime<Utc>>, _>("started_at")?
            .unwrap_or_else(|| r.try_get("created_at").unwrap_or_else(|_| Utc::now()));
        let updated_at: DateTime<Utc> = r.try_get("updated_at")?;
        let is_today: bool = r.try_get("is_today")?;
        let channel_id: Option<Uuid> = r.try_get("channel_id")?;
        let trigger_text: Option<String> = r.try_get("trigger_text")?;

        let unresolved = matches!(
            status.as_str(),
            "queued" | "running" | "failed" | "interrupted"
        );
        if matches!(status.as_str(), "failed" | "interrupted") {
            failed_since = Some(failed_since.map_or(started_at, |cur| cur.min(started_at)));
        }

        let raw_title = result_summary
            .as_ref()
            .and_then(|v| v.get("title").and_then(Value::as_str))
            .or(trigger_text.as_deref().filter(|t| !t.trim().is_empty()))
            .unwrap_or(&origin);
        let raw_detail = error
            .as_deref()
            .or_else(|| {
                result_summary
                    .as_ref()
                    .and_then(|v| v.get("summary").and_then(Value::as_str))
            })
            .unwrap_or("");

        let item = PanelTaskSummary {
            id,
            bot_id: r.try_get("bot_id")?,
            status,
            title: mask_line(raw_title, MAX_TITLE_CHARS, known),
            detail: mask_line(raw_detail, MAX_DETAIL_CHARS, known),
            unresolved,
            started_at: started_at.to_rfc3339(),
            updated_at: updated_at.to_rfc3339(),
            origin,
            channel_id,
        };

        if unresolved || is_today {
            today.push(item);
        } else {
            earlier.push(item);
        }
    }

    Ok(PanelRuns {
        today,
        earlier,
        failed_since,
    })
}

/// Layer 2: `GET /api/v0/activity/panel/bots/:botId`
pub async fn build_panel_bot_detail(
    state: &AppState,
    auth: &AuthContext,
    bot_id: Uuid,
) -> ApiResult<Value> {
    assert_bot_ownership(state, auth, bot_id).await?;
    let known = load_known_secrets(&state.pool, &state.config.auth_secret).await;

    let bot_row = sqlx::query("SELECT name, updated_at FROM bots WHERE id = $1")
        .bind(bot_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("bot_not_found", "Bot not found"))?;
    let raw_name: String = bot_row.try_get("name")?;
    let bot_updated: DateTime<Utc> = bot_row.try_get("updated_at")?;

    let summary = summarize_bot(&state.pool, bot_id, &raw_name, bot_updated, &known).await?;
    let user_tz = load_user_timezone(&state.pool, &auth.user_id).await;

    // Scheduled routines for this bot
    let routine_rows = sqlx::query(
        r#"
        SELECT id, name, schedule_kind, next_run_at, enabled
        FROM routines
        WHERE bot_id = $1 AND enabled = true
        ORDER BY next_run_at ASC NULLS LAST
        LIMIT 50
        "#,
    )
    .bind(bot_id)
    .fetch_all(&state.pool)
    .await?;

    let scheduled: Vec<Value> = routine_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            let name: String = r.try_get("name")?;
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "name": mask_line(&name, MAX_TITLE_CHARS, &known),
                "scheduleKind": r.try_get::<String, _>("schedule_kind")?,
                "nextRunAt": r.try_get::<Option<DateTime<Utc>>, _>("next_run_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    let PanelRuns {
        today,
        earlier,
        failed_since,
    } = panel_runs(state, RunScope::Bot(bot_id), &user_tz, &known).await?;

    // Pending approvals for this bot (structured allowlist fields only!)
    let approval_rows = sqlx::query(
        r#"
        SELECT ar.id, ar.kind, ar.status, ar.request_payload, ar.created_at, ar.expires_at
        FROM approval_requests ar
        LEFT JOIN runs r ON r.id = ar.run_id
        WHERE ar.bot_id = $1
          AND ar.status IN ('pending', 'approval_pending', 'verification_pending')
          AND (ar.expires_at IS NULL OR ar.expires_at > now())
          AND (r.id IS NULL OR r.status <> 'cancelled')
        ORDER BY ar.created_at ASC
        "#,
    )
    .bind(bot_id)
    .fetch_all(&state.pool)
    .await?;

    let approvals: Vec<Value> = approval_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            let kind: String = r.try_get("kind")?;
            let payload: Value = r.try_get("request_payload")?;
            let raw_title = payload
                .get("title")
                .or_else(|| payload.get("summary"))
                .and_then(Value::as_str)
                .unwrap_or("Approval required");
            let raw_preview = payload
                .get("preview")
                .or_else(|| payload.get("detail"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let mut item = json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "kind": kind,
                "status": r.try_get::<String, _>("status")?,
                "title": mask_line(raw_title, MAX_TITLE_CHARS, &known),
                "preview": mask_line(raw_preview, MAX_DETAIL_CHARS, &known),
                "createdAt": r.try_get::<DateTime<Utc>, _>("created_at")?,
                "expiresAt": r.try_get::<Option<DateTime<Utc>>, _>("expires_at")?,
            });
            if kind == "imessage_send" {
                if let Some(recipient) = payload.get("recipient").and_then(Value::as_str) {
                    item["recipient"] = json!(mask_line(recipient, MAX_DETAIL_CHARS, &known));
                }
                if let Some(machine) = payload.get("machineLabel").and_then(Value::as_str) {
                    item["detail"] = json!(mask_line(machine, MAX_DETAIL_CHARS, &known));
                }
                if let Some(body) = payload.get("preview").and_then(Value::as_str) {
                    item["bodyPreview"] = json!(mask_line(body, 600, &known));
                }
                if let Some(mid) = payload.get("messageId") {
                    item["messageId"] = mid.clone();
                }
                if let Some(cid) = payload.get("channelId") {
                    item["channelId"] = cid.clone();
                }
            }
            Ok(item)
        })
        .collect::<Result<_, _>>()?;

    // Outcomes led by this bot
    let goal_rows = sqlx::query(
        r#"
        SELECT id, title, summary, status, due_at, updated_at
        FROM outcomes
        WHERE lead_bot_id = $1 AND archived_at IS NULL
        ORDER BY updated_at DESC
        LIMIT 25
        "#,
    )
    .bind(bot_id)
    .fetch_all(&state.pool)
    .await?;

    let goals: Vec<Value> = goal_rows
        .iter()
        .map(|r| -> Result<Value, sqlx::Error> {
            let title: String = r.try_get("title")?;
            let summary: Option<String> = r.try_get("summary")?;
            Ok(json!({
                "id": r.try_get::<Uuid, _>("id")?,
                "title": mask_line(&title, MAX_TITLE_CHARS, &known),
                "summary": mask_line(summary.as_deref().unwrap_or(""), MAX_DETAIL_CHARS, &known),
                "status": r.try_get::<String, _>("status")?,
                "dueAt": r.try_get::<Option<DateTime<Utc>>, _>("due_at")?,
                "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at")?,
            }))
        })
        .collect::<Result<_, _>>()?;

    Ok(json!({
        "summary": summary,
        "scheduled": scheduled,
        "today": today,
        "earlier": earlier,
        "approvals": approvals,
        "goals": goals,
        "failedSince": failed_since.map(|d| d.to_rfc3339()),
        "generatedAt": Utc::now().to_rfc3339(),
        "truncated": false,
    }))
}

/// Layer 3: `GET /api/v0/activity/panel/tasks/:taskId`
pub async fn build_panel_task_detail(
    state: &AppState,
    auth: &AuthContext,
    task_id: Uuid,
) -> ApiResult<Value> {
    let run_row = sqlx::query(
        r#"
        SELECT r.id, r.bot_id, r.origin, r.status, r.error, r.result_summary, r.started_at,
               r.created_at, r.updated_at, r.channel_id, m.content AS trigger_text
        FROM runs r
        LEFT JOIN channel_messages m ON m.id = r.user_message_id
        WHERE r.id = $1
        "#,
    )
    .bind(task_id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("task_not_found", "Task not found"))?;

    let bot_id: Uuid = run_row.try_get("bot_id")?;
    assert_bot_ownership(state, auth, bot_id).await?;

    let known = load_known_secrets(&state.pool, &state.config.auth_secret).await;

    let origin: String = run_row.try_get("origin")?;
    let status: String = run_row.try_get("status")?;
    let error: Option<String> = run_row.try_get("error")?;
    let result_summary: Option<Value> = run_row.try_get("result_summary")?;
    let started_at: DateTime<Utc> = run_row
        .try_get::<Option<DateTime<Utc>>, _>("started_at")?
        .unwrap_or_else(|| run_row.try_get("created_at").unwrap_or_else(|_| Utc::now()));
    let updated_at: DateTime<Utc> = run_row.try_get("updated_at")?;
    let channel_id: Option<Uuid> = run_row.try_get("channel_id")?;
    let trigger_text: Option<String> = run_row.try_get("trigger_text")?;

    let raw_title = result_summary
        .as_ref()
        .and_then(|v| v.get("title").and_then(Value::as_str))
        .or(trigger_text.as_deref().filter(|t| !t.trim().is_empty()))
        .unwrap_or(&origin);
    let raw_detail = error
        .as_deref()
        .or_else(|| {
            result_summary
                .as_ref()
                .and_then(|v| v.get("summary").and_then(Value::as_str))
        })
        .unwrap_or("");

    let task = PanelTaskSummary {
        id: task_id,
        bot_id,
        status: status.clone(),
        title: mask_line(raw_title, MAX_TITLE_CHARS, &known),
        detail: mask_line(raw_detail, MAX_DETAIL_CHARS, &known),
        unresolved: matches!(
            status.as_str(),
            "queued" | "running" | "failed" | "interrupted"
        ),
        started_at: started_at.to_rfc3339(),
        updated_at: updated_at.to_rfc3339(),
        origin: origin.clone(),
        channel_id,
    };

    let item_rows = sqlx::query(
        r#"
        SELECT id, sequence, kind, status, payload, created_at, updated_at
        FROM run_items
        WHERE run_id = $1
        ORDER BY sequence ASC
        "#,
    )
    .bind(task_id)
    .fetch_all(&state.pool)
    .await?;

    // Build ops with consecutive `reasoning` merging (with `repeatCount`) and strict allowlist + masking
    let mut merged: Vec<PanelOp> = Vec::new();
    for r in item_rows {
        let id: Uuid = r.try_get("id")?;
        let seq: i32 = r.try_get("sequence")?;
        let kind: String = r.try_get("kind")?;
        let item_status: String = r.try_get("status")?;
        let payload: Value = r.try_get("payload")?;
        let created_at: DateTime<Utc> = r.try_get("created_at")?;
        let item_updated_at: DateTime<Utc> = r.try_get("updated_at")?;
        let ended_at = (!matches!(item_status.as_str(), "running" | "pending"))
            .then(|| item_updated_at.to_rfc3339());

        if kind == "reasoning"
            && let Some(last) = merged.last_mut()
            && last.kind == "reasoning"
            && last.status == item_status
        {
            let prev = last.repeat_count.unwrap_or(1);
            last.repeat_count = Some(prev + 1);
            last.ended_at = ended_at;
            if let Some(txt) = payload
                .get("text")
                .or_else(|| payload.get("detail"))
                .and_then(Value::as_str)
            {
                last.detail = mask_line(txt, MAX_DETAIL_CHARS, &known);
            }
            continue;
        }

        // Structured allowlist extraction (never expose raw headers/credentials/secrets objects)
        let raw_op_title = payload
            .get("title")
            .or_else(|| payload.get("toolName"))
            .and_then(Value::as_str)
            .unwrap_or(&kind);
        let raw_op_detail = payload
            .get("detail")
            .or_else(|| payload.get("text"))
            .or_else(|| payload.get("summary"))
            .or_else(|| payload.get("error"))
            .or_else(|| payload.get("errorMessage"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let tool_name = payload
            .get("toolName")
            .or_else(|| payload.get("tool"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let (input, input_truncated) =
            match payload.get("arguments").or_else(|| payload.get("input")) {
                Some(Value::Null) | None => (None, None),
                Some(Value::Object(obj)) if obj.is_empty() => (None, None),
                Some(v) => {
                    let text = match v {
                        Value::String(s) => s.clone(),
                        other => serde_json::to_string_pretty(other).unwrap_or_default(),
                    };
                    let (m, tr) = mask_bounded(&text, MAX_COMMAND_CHARS, &known);
                    (Some(m), Some(tr))
                }
            };

        let (command, command_truncated) = match payload.get("command").and_then(Value::as_str) {
            Some(c) => {
                let (m, tr) = mask_bounded(c, MAX_COMMAND_CHARS, &known);
                (Some(m), Some(tr))
            }
            None => (None, None),
        };

        let (output, output_truncated) = match payload
            .get("output")
            .or_else(|| payload.get("stdout"))
            .and_then(Value::as_str)
        {
            Some(o) => {
                let (m, tr) = mask_bounded(o, MAX_OUTPUT_CHARS, &known);
                (Some(m), Some(tr))
            }
            None => (None, None),
        };

        merged.push(PanelOp {
            id,
            sequence: seq,
            kind: kind.clone(),
            status: item_status,
            title: mask_line(raw_op_title, MAX_TITLE_CHARS, &known),
            detail: mask_line(raw_op_detail, MAX_DETAIL_CHARS, &known),
            command,
            command_truncated,
            output,
            output_truncated,
            repeat_count: if kind == "reasoning" { Some(1) } else { None },
            created_at: created_at.to_rfc3339(),
            ended_at,
            tool_name,
            input,
            input_truncated,
        });
    }

    // Retain all failed ops even when truncating to MAX_OPS_PER_TASK
    let truncated = merged.len() > MAX_OPS_PER_TASK;
    let ops = if truncated {
        let mut kept: Vec<PanelOp> = Vec::with_capacity(MAX_OPS_PER_TASK);
        let failed_ops: Vec<PanelOp> = merged
            .iter()
            .filter(|op| op.status == "failed" || op.kind == "error")
            .cloned()
            .collect();
        let non_failed: Vec<PanelOp> = merged
            .into_iter()
            .filter(|op| op.status != "failed" && op.kind != "error")
            .collect();
        let remaining_slots = MAX_OPS_PER_TASK.saturating_sub(failed_ops.len());
        let skip = non_failed.len().saturating_sub(remaining_slots);
        kept.extend(non_failed.into_iter().skip(skip));
        kept.extend(failed_ops);
        kept.sort_by_key(|op| op.sequence);
        kept
    } else {
        merged
    };

    Ok(json!({
        "task": task,
        "ops": ops,
        "truncated": truncated,
        "generatedAt": Utc::now().to_rfc3339(),
    }))
}

/// `POST /api/v0/activity/panel/tasks/:taskId/dismiss`
pub async fn dismiss_panel_task(
    state: &AppState,
    auth: &AuthContext,
    task_id: Uuid,
) -> ApiResult<Value> {
    let row = sqlx::query("SELECT bot_id, status FROM runs WHERE id = $1")
        .bind(task_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("task_not_found", "Task not found"))?;
    let bot_id: Uuid = row.try_get("bot_id")?;
    let status: String = row.try_get("status")?;
    assert_bot_ownership(state, auth, bot_id).await?;

    if matches!(status.as_str(), "queued" | "running") {
        return Err(ApiError::conflict(
            "task_still_active",
            "Active running or queued tasks cannot be dismissed",
        ));
    }

    sqlx::query(
        r#"
        UPDATE runs
        SET result_summary = jsonb_set(COALESCE(result_summary, '{}'::jsonb), '{panelDismissed}', 'true'::jsonb),
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(task_id)
    .execute(&state.pool)
    .await?;

    Ok(json!({
        "id": task_id,
        "dismissed": true,
    }))
}

/// `POST /api/v0/activity/panel/approvals/:approvalId/(approve|reject)`
pub async fn decide_panel_approval(
    state: &AppState,
    auth: &AuthContext,
    approval_id: Uuid,
    action: PanelApprovalAction,
) -> ApiResult<Value> {
    // Resolve underlying bot_id BEFORE mutating anything, and enforce ownership guard!
    let bot_id = resolve_approval_bot_id(&state.pool, approval_id).await?;
    if let Some(bid) = bot_id {
        assert_bot_ownership(state, auth, bid).await?;
    } else if state.config.is_enterprise() {
        // Verify owner_user_id directly if no bot_id linked
        let owner: Option<String> =
            sqlx::query_scalar("SELECT owner_user_id FROM approval_requests WHERE id = $1")
                .bind(approval_id)
                .fetch_optional(&state.pool)
                .await?;
        if let Some(owner_id) = owner
            && owner_id != auth.user_id
        {
            return Err(ApiError::forbidden(
                "bot_ownership_forbidden",
                "Approval does not belong to the current user",
            ));
        }
    }

    // Specialize `imessage_send` approvals so panel Approve/Reject executes real Mac delivery or discard
    let imessage_row = sqlx::query(
        r#"
        SELECT kind, status, message_id
        FROM approval_requests
        WHERE id = $1
        "#,
    )
    .bind(approval_id)
    .fetch_optional(&state.pool)
    .await?;

    if let Some(row) = imessage_row
        && row.try_get::<String, _>("kind")? == "imessage_send"
        && let Some(msg_id) = row.try_get::<Option<Uuid>, _>("message_id")?
    {
        let prior_status: String = row.try_get("status")?;
        let target_action = match action {
            PanelApprovalAction::Approve => "send",
            PanelApprovalAction::Reject => "cancel",
        };
        if (action == PanelApprovalAction::Approve
            && matches!(prior_status.as_str(), "approved" | "consumed"))
            || (action == PanelApprovalAction::Reject && prior_status == "denied")
        {
            return Ok(json!({
                "id": approval_id,
                "kind": "imessage_send",
                "action": action.as_str(),
                "status": prior_status,
                "pending": false,
                "idempotent": true,
            }));
        }
        let mutated = crate::host_bridge::messages_send::mutate_imessage_send_core(
            state,
            auth,
            msg_id,
            target_action,
        )
        .await?;
        let card_state = mutated
            .get("message")
            .and_then(|m| m.get("metadata"))
            .and_then(|md| md.get("cardState"))
            .and_then(Value::as_str)
            .unwrap_or("pending");
        let still_pending = card_state == "pending";
        let resolved_status = match card_state {
            "sent" => "consumed",
            "dismissed" => "denied",
            "pending" => "pending",
            other => other,
        };
        return Ok(json!({
            "id": approval_id,
            "kind": "imessage_send",
            "action": action.as_str(),
            "status": resolved_status,
            "pending": still_pending,
            "idempotent": false,
            "message": mutated.get("message"),
        }));
    }

    let decision = state
        .approval_ports
        .resolve_approval(&state.pool, approval_id, bot_id, &auth.user_id, action)
        .await?;
    if action == PanelApprovalAction::Reject {
        state.plugins.purge_approval_leases(approval_id);
    }
    state.wakeup.notify();
    Ok(serde_json::to_value(decision).unwrap_or_default())
}

async fn resolve_approval_bot_id(pool: &PgPool, approval_id: Uuid) -> ApiResult<Option<Uuid>> {
    if let Some(bot_opt) =
        sqlx::query_scalar::<_, Option<Uuid>>("SELECT bot_id FROM approval_requests WHERE id = $1")
            .bind(approval_id)
            .fetch_optional(pool)
            .await?
    {
        return Ok(bot_opt);
    }

    if let Some(lead_bot) = sqlx::query_scalar::<_, Option<Uuid>>(
        r#"
        SELECT o.lead_bot_id
        FROM outcome_contract_revisions ocr
        INNER JOIN outcomes o ON o.id = ocr.outcome_id
        WHERE ocr.id = $1
        "#,
    )
    .bind(approval_id)
    .fetch_optional(pool)
    .await?
    {
        return Ok(lead_bot);
    }

    Err(ApiError::not_found(
        "approval_not_found",
        "Approval item not found",
    ))
}

async fn load_user_timezone(pool: &PgPool, user_id: &str) -> String {
    let val =
        sqlx::query_scalar::<_, Value>("SELECT value FROM account_preferences WHERE user_id = $1")
            .bind(user_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();

    let tz_str = val.as_ref().and_then(|v| {
        v.get("overrideTimeZone")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                v.get("detectedTimeZone")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            })
    });

    if let Some(candidate) = tz_str
        && let Ok(true) = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM pg_timezone_names WHERE name = $1)",
        )
        .bind(candidate)
        .fetch_one(pool)
        .await
    {
        return candidate.to_owned();
    }

    "UTC".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headline_status_priority_is_strictly_ordered() {
        assert!(PanelHeadlineStatus::WaitingApproval > PanelHeadlineStatus::Failed);
        assert!(PanelHeadlineStatus::Failed > PanelHeadlineStatus::Running);
        assert!(PanelHeadlineStatus::Running > PanelHeadlineStatus::Queued);
        assert!(PanelHeadlineStatus::Queued > PanelHeadlineStatus::Submitted);
        assert!(PanelHeadlineStatus::Submitted > PanelHeadlineStatus::Idle);

        // Cancelled run's approval must NOT trigger waiting_approval
        assert_eq!(
            derive_panel_task_status("cancelled", true),
            PanelHeadlineStatus::Idle
        );
        assert_eq!(
            derive_panel_task_status("running", true),
            PanelHeadlineStatus::WaitingApproval
        );
    }
}
