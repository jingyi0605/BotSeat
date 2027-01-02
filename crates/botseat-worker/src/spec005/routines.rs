//! Timezone-aware Routine scheduler (`cron`/`interval`) with `dedupe_key` idempotency
//! and `automation` queue consumer wired to `BotRunExecutor` (`FP-036`, `P0-1`, `P1-6`).

use std::sync::Arc;
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use botseat_core::CoreError;
use botseat_core::enterprise::EnterpriseRuntimePolicy;
use botseat_core::enums::{RoutineExecutionKind, RoutineScheduleKind};
use botseat_core::group::BotLeaseScope;
use botseat_core::ids::new_uuid_v7;
use botseat_core::models::JobRecord;
use botseat_core::routine::{CronSchedule, compute_next_cron_naive};
use botseat_db::{DbError, RuntimeRepo, Spec005BotRepo, Spec005CalendarRepo, Spec005RoutineRepo};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio_util::sync::CancellationToken;
use tracing::{error, warn};
use uuid::Uuid;

use crate::runtime::JobHandler;
use crate::spec005::executor::{
    BotRunExecutor, RoutineTurnRequest, build_running_run, spawn_lease_heartbeat,
};
use crate::spec005::relay::{HttpProjectReplyRelay, ProjectReplyRelay};

const AUTOMATION_LEASE_SECS: i64 = 120;
const AUTOMATION_HEARTBEAT_INTERVAL: StdDuration = StdDuration::from_secs(20);

/// Advance a due routine's `next_run_at` to the next future fire time, preserving existing
/// `next_run_at` on cron/timezone parse errors. Returns the newly computed `next_run_at` if updated.
async fn advance_routine_next_run_after_fire(
    pool: &PgPool,
    r_repo: &Spec005RoutineRepo,
    cal_repo: &Spec005CalendarRepo,
    routine: &botseat_core::models::Routine,
) -> Result<Option<DateTime<Utc>>, DbError> {
    match routine.schedule_kind {
        RoutineScheduleKind::Interval => {
            let secs = routine.interval_seconds.unwrap_or(300).max(300);
            let next_run = Utc::now() + Duration::seconds(i64::from(secs));
            r_repo
                .advance_routine_next_run(routine.id, Some(next_run))
                .await?;
            Ok(Some(next_run))
        }
        RoutineScheduleKind::Cron => {
            let owner = sqlx::query_scalar::<_, String>(
                "SELECT owner_user_id FROM routine_owners WHERE id = $1",
            )
            .bind(routine.id)
            .fetch_one(pool)
            .await?;
            let owner_tz = cal_repo.effective_owner_time_zone(&owner).await?;
            let tz = if routine.timezone_mode == "fixed" {
                routine.timezone.as_deref().unwrap_or(&owner_tz)
            } else {
                &owner_tz
            };
            let mut exprs: Vec<String> = routine
                .trigger_config
                .get("schedules")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if exprs.is_empty()
                && let Some(ref single) = routine.cron_expression
            {
                exprs.push(single.clone());
            }
            let mut parsed = Vec::with_capacity(exprs.len());
            let mut parse_failed = false;
            for e in &exprs {
                match CronSchedule::parse(e) {
                    Ok(sched) => parsed.push(sched),
                    Err(err) => {
                        error!(
                            routine_id = %routine.id,
                            cron_expression = %e,
                            error = %err,
                            "Failed to parse routine cron expression; preserving existing next_run_at"
                        );
                        parse_failed = true;
                    }
                }
            }
            if parse_failed || parsed.is_empty() {
                return Ok(routine.next_run_at);
            }
            match cal_repo.utc_to_local_naive(Utc::now(), tz).await {
                Ok(now_local) => {
                    if let Some(next_local) = compute_next_cron_naive(&parsed, now_local) {
                        match cal_repo.local_naive_to_utc(next_local, tz).await {
                            Ok(next_utc) => {
                                r_repo
                                    .advance_routine_next_run(routine.id, Some(next_utc))
                                    .await?;
                                return Ok(Some(next_utc));
                            }
                            Err(err) => {
                                error!(
                                    routine_id = %routine.id,
                                    timezone = %tz,
                                    error = %err,
                                    "Failed to convert next cron fire to UTC; preserving existing next_run_at"
                                );
                            }
                        }
                    } else {
                        error!(
                            routine_id = %routine.id,
                            timezone = %tz,
                            "No upcoming cron trigger found within 4 years; preserving existing next_run_at"
                        );
                    }
                }
                Err(err) => {
                    error!(
                        routine_id = %routine.id,
                        timezone = %tz,
                        error = %err,
                        "Failed to evaluate routine timezone; preserving existing next_run_at"
                    );
                }
            }
            Ok(routine.next_run_at)
        }
        RoutineScheduleKind::Event => Ok(None),
    }
}

/// Scan due `cron` and `interval` routines (including those on hidden sidebar channels, excluding
/// archived/frozen bots), trigger deduplicated `routine_executions` (`dedupe_key = routine:<id>:<ts>`),
/// and advance `next_run_at`. If cron/timezone resolution fails, logs a structured error and
/// PRESERVES the existing `next_run_at` instead of writing `NULL` (`P1-6`).
pub async fn dispatch_due_routines(pool: &PgPool) -> Result<usize, DbError> {
    let r_repo = Spec005RoutineRepo::new(pool.clone());
    let cal_repo = Spec005CalendarRepo::new(pool.clone());
    let due = r_repo.list_due_routines().await?;

    let mut triggered = 0usize;
    for routine in due {
        let scheduled_for = routine.next_run_at.unwrap_or_else(Utc::now);
        let dedupe_key = format!("routine:{}:{}", routine.id, scheduled_for.timestamp());

        if r_repo
            .trigger_routine_execution(
                routine.id,
                RoutineExecutionKind::Scheduled,
                Some(&dedupe_key),
                Some(scheduled_for),
                None,
            )
            .await?
            .is_some()
        {
            triggered += 1;
        }

        let _ = advance_routine_next_run_after_fire(pool, &r_repo, &cal_repo, &routine).await?;
    }

    Ok(triggered)
}

async fn resolve_project_routine_seat_id(
    pool: &PgPool,
    routine: &botseat_core::models::Routine,
) -> Result<Option<String>, DbError> {
    if let Some(sid) = routine
        .trigger_config
        .get("seatId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(Some(sid.to_owned()));
    }
    if let Some(cid) = routine.channel_id {
        let cached = sqlx::query_scalar::<_, Option<String>>(
            "SELECT metadata->>'mySeatId' FROM channels WHERE id = $1",
        )
        .bind(cid)
        .fetch_optional(pool)
        .await?
        .flatten()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
        return Ok(cached);
    }
    Ok(None)
}

async fn persist_pending_skipped_report(
    pool: &PgPool,
    routine_id: Uuid,
    ran_at: DateTime<Utc>,
    next_run_at: Option<DateTime<Utc>>,
) -> Result<(), DbError> {
    let payload = json!({
        "status": "skipped_paused",
        "ranAt": ran_at.to_rfc3339(),
        "nextRunAt": next_run_at.map(|t| t.to_rfc3339()),
    });
    sqlx::query(
        r#"
        UPDATE routines
        SET trigger_config = jsonb_set(
                COALESCE(trigger_config, '{}'::jsonb),
                '{pendingSkippedReport}',
                $2::jsonb,
                true
            ),
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(routine_id)
    .bind(payload)
    .execute(pool)
    .await?;
    Ok(())
}

/// While enterprise background consumption is paused, record and report `skipped_paused` for any
/// due project routines (advancing `next_run_at` so stale runs never fire on resume) and mark any
/// already-queued project routine executions as `skipped` so they are never executed after resume.
pub async fn skip_due_project_routines_while_paused(
    pool: &PgPool,
    bridge: Option<&dyn ProjectScheduleBridge>,
) -> Result<usize, DbError> {
    let r_repo = Spec005RoutineRepo::new(pool.clone());
    let cal_repo = Spec005CalendarRepo::new(pool.clone());
    let mut skipped_count = 0usize;

    // 1. Due project routines: record skipped execution, advance next_run_at, and report skipped_paused
    let due = r_repo.list_due_routines().await?;
    for routine in due {
        let Some(project_id) = routine
            .trigger_config
            .get("projectId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            continue;
        };
        if routine
            .trigger_config
            .get("pendingDelete")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let scheduled_for = routine.next_run_at.unwrap_or_else(Utc::now);
        let dedupe_key = format!("routine:{}:{}", routine.id, scheduled_for.timestamp());
        let rev_id: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT rr.id
            FROM routine_revisions rr
            INNER JOIN routines r ON r.id = rr.routine_id AND r.current_revision = rr.revision
            WHERE r.id = $1
            LIMIT 1
            "#,
        )
        .bind(routine.id)
        .fetch_optional(pool)
        .await?;
        let Some(routine_revision_id) = rev_id else {
            continue;
        };
        let inserted = sqlx::query(
            r#"
            INSERT INTO routine_executions (
                id, routine_id, routine_revision_id, run_id, channel_message_id,
                kind, status, dedupe_key, scheduled_for, started_at, completed_at, error, created_at
            )
            VALUES ($1, $2, $3, NULL, NULL, 'scheduled', 'skipped', $4, $5, now(), now(), 'skipped_paused: enterprise_policy_paused', now())
            ON CONFLICT (dedupe_key) DO NOTHING
            "#,
        )
        .bind(new_uuid_v7())
        .bind(routine.id)
        .bind(routine_revision_id)
        .bind(&dedupe_key)
        .bind(scheduled_for)
        .execute(pool)
        .await?
        .rows_affected();

        let next_run =
            advance_routine_next_run_after_fire(pool, &r_repo, &cal_repo, &routine).await?;
        if inserted == 0 {
            continue;
        }
        skipped_count += 1;

        let ran_at = Utc::now();
        let bot_id = routine.bot_id.or(routine.executor_bot_id);
        let seat_id = resolve_project_routine_seat_id(pool, &routine).await?;
        let mut reported = false;
        if let (Some(b), Some(bid), Some(sid)) = (bridge, bot_id, seat_id.as_deref()) {
            match b
                .report_run(
                    &project_id,
                    routine.id,
                    bid,
                    sid,
                    "skipped_paused",
                    ran_at,
                    next_run,
                )
                .await
            {
                Ok(()) => reported = true,
                Err(err) => {
                    warn!(
                        project_id = %project_id,
                        routine_id = %routine.id,
                        error = %err,
                        "Failed reporting paused project schedule skip to Hub; will retry on resume"
                    );
                }
            }
        }
        if !reported {
            let _ = persist_pending_skipped_report(pool, routine.id, ran_at, next_run).await;
        }
    }

    // 2. Already-queued executions for project routines: mark skipped and drop queued automation jobs
    // so stale runs enqueued right before pause do NOT execute after resume.
    let stale_rows = sqlx::query(
        r#"
        SELECT re.id AS exec_id, re.routine_id
        FROM routine_executions re
        INNER JOIN routines r ON r.id = re.routine_id
        WHERE re.status = 'queued'
          AND COALESCE(r.trigger_config->>'projectId', '') <> ''
        "#,
    )
    .fetch_all(pool)
    .await?;
    for row in stale_rows {
        let exec_id: Uuid = row.try_get("exec_id")?;
        let routine_id: Uuid = row.try_get("routine_id")?;
        let updated = sqlx::query(
            r#"
            UPDATE routine_executions
            SET status = 'skipped',
                completed_at = now(),
                error = 'skipped_paused: enterprise_policy_paused'
            WHERE id = $1 AND status = 'queued'
            "#,
        )
        .bind(exec_id)
        .execute(pool)
        .await?
        .rows_affected();
        if updated == 0 {
            continue;
        }
        let _ = sqlx::query(
            r#"
            DELETE FROM job_queue
            WHERE queue_name = 'automation'
              AND status IN ('queued', 'retry_scheduled')
              AND payload->>'executionId' = $1
            "#,
        )
        .bind(exec_id.to_string())
        .execute(pool)
        .await;
        skipped_count += 1;

        if let Some(routine) = r_repo.get_routine(routine_id).await?
            && let Some(project_id) = routine
                .trigger_config
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            let ran_at = Utc::now();
            let bot_id = routine.bot_id.or(routine.executor_bot_id);
            let seat_id = resolve_project_routine_seat_id(pool, &routine).await?;
            let mut reported = false;
            if let (Some(b), Some(bid), Some(sid)) = (bridge, bot_id, seat_id.as_deref()) {
                match b
                    .report_run(
                        project_id,
                        routine.id,
                        bid,
                        sid,
                        "skipped_paused",
                        ran_at,
                        routine.next_run_at,
                    )
                    .await
                {
                    Ok(()) => reported = true,
                    Err(err) => {
                        warn!(
                            project_id = %project_id,
                            routine_id = %routine.id,
                            error = %err,
                            "Failed reporting stale queued project routine skip to Hub; will retry on resume"
                        );
                    }
                }
            }
            if !reported {
                let _ =
                    persist_pending_skipped_report(pool, routine.id, ran_at, routine.next_run_at)
                        .await;
            }
        }
    }

    Ok(skipped_count)
}

/// Flush any deferred `skipped_paused` reports that could not reach Hub while enterprise was paused.
pub async fn flush_pending_project_schedule_skip_reports(
    pool: &PgPool,
    bridge: &dyn ProjectScheduleBridge,
) -> Result<usize, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id
        FROM routines
        WHERE COALESCE(trigger_config->>'projectId', '') <> ''
          AND trigger_config ? 'pendingSkippedReport'
        "#,
    )
    .fetch_all(pool)
    .await?;
    let r_repo = Spec005RoutineRepo::new(pool.clone());
    let mut flushed = 0usize;
    for row in rows {
        let routine_id: Uuid = row.try_get("id")?;
        let Some(routine) = r_repo.get_routine(routine_id).await? else {
            continue;
        };
        let Some(project_id) = routine
            .trigger_config
            .get("projectId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(pending) = routine.trigger_config.get("pendingSkippedReport") else {
            continue;
        };
        let status = pending
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("skipped_paused");
        let ran_at = pending
            .get("ranAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(Utc::now);
        let next_run = pending
            .get("nextRunAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .or(routine.next_run_at);
        let Some(bid) = routine.bot_id.or(routine.executor_bot_id) else {
            continue;
        };
        let Some(sid) = resolve_project_routine_seat_id(pool, &routine).await? else {
            continue;
        };
        match bridge
            .report_run(project_id, routine.id, bid, &sid, status, ran_at, next_run)
            .await
        {
            Ok(()) => {
                sqlx::query(
                    r#"
                    UPDATE routines
                    SET trigger_config = COALESCE(trigger_config, '{}'::jsonb) - 'pendingSkippedReport',
                        updated_at = now()
                    WHERE id = $1
                    "#,
                )
                .bind(routine.id)
                .execute(pool)
                .await?;
                flushed += 1;
            }
            Err(err) => {
                warn!(
                    project_id = %project_id,
                    routine_id = %routine.id,
                    error = %err,
                    "Retrying pending skipped_paused report to Hub failed"
                );
            }
        }
    }
    Ok(flushed)
}

/// Decision returned by pre-execution authorization check for a project routine (`Spec 024.1` Task 2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectScheduleGateDecision {
    Allowed {
        seat_id: String,
    },
    Skip {
        /// `"skipped_unauthorized"` or `"skipped_paused"`
        status: String,
        seat_id: Option<String>,
        reason: String,
    },
}

/// Bridge allowing `AutomationQueueHandler` to verify project seat authorization / enterprise
/// connection before executing a project routine and to report execution outcomes back to Hub.
#[async_trait]
pub trait ProjectScheduleBridge: Send + Sync {
    async fn check_execution_gate(
        &self,
        project_id: &str,
        routine_id: Uuid,
        bot_id: Uuid,
        seat_id: Option<&str>,
    ) -> Result<ProjectScheduleGateDecision, String>;

    #[allow(clippy::too_many_arguments)]
    async fn report_run(
        &self,
        project_id: &str,
        routine_id: Uuid,
        bot_id: Uuid,
        seat_id: &str,
        status: &str,
        ran_at: DateTime<Utc>,
        next_run_at: Option<DateTime<Utc>>,
    ) -> Result<(), String>;
}

/// Default HTTP implementation calling local `botseat-server` internal project schedule endpoints.
#[derive(Debug, Clone)]
pub struct HttpProjectScheduleBridge {
    internal_server_url: String,
    control_token: Option<String>,
    http: reqwest::Client,
}

impl HttpProjectScheduleBridge {
    pub fn new(internal_server_url: String, control_token: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(StdDuration::from_secs(5))
            .timeout(StdDuration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            internal_server_url,
            control_token,
            http,
        }
    }
}

#[async_trait]
impl ProjectScheduleBridge for HttpProjectScheduleBridge {
    async fn check_execution_gate(
        &self,
        project_id: &str,
        routine_id: Uuid,
        bot_id: Uuid,
        seat_id: Option<&str>,
    ) -> Result<ProjectScheduleGateDecision, String> {
        let base = self.internal_server_url.trim_end_matches('/');
        let url = format!(
            "{base}/api/internal/enterprise/projects/{project_id}/schedules/{routine_id}/check-gate"
        );
        let mut req = self.http.post(&url).json(&json!({
            "botId": bot_id,
            "seatId": seat_id,
        }));
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("project schedule gate HTTP error: {e}"))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!("project schedule gate HTTP {status}: {text}"));
        }
        let val: Value = serde_json::from_str(&text)
            .map_err(|e| format!("invalid project schedule gate JSON: {e}"))?;
        let allowed = val.get("allowed").and_then(Value::as_bool).unwrap_or(false);
        let resolved_seat = val
            .get("seatId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if allowed {
            let sid = resolved_seat
                .or_else(|| seat_id.map(str::to_owned))
                .unwrap_or_default();
            Ok(ProjectScheduleGateDecision::Allowed { seat_id: sid })
        } else {
            let skip_status = val
                .get("skipStatus")
                .and_then(Value::as_str)
                .unwrap_or("skipped_paused")
                .to_owned();
            let reason = val
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("enterprise_gate_denied")
                .to_owned();
            Ok(ProjectScheduleGateDecision::Skip {
                status: skip_status,
                seat_id: resolved_seat.or_else(|| seat_id.map(str::to_owned)),
                reason,
            })
        }
    }

    async fn report_run(
        &self,
        project_id: &str,
        routine_id: Uuid,
        bot_id: Uuid,
        seat_id: &str,
        status: &str,
        ran_at: DateTime<Utc>,
        next_run_at: Option<DateTime<Utc>>,
    ) -> Result<(), String> {
        let base = self.internal_server_url.trim_end_matches('/');
        let url = format!(
            "{base}/api/internal/enterprise/projects/{project_id}/schedules/{routine_id}/report-run"
        );
        let mut req = self.http.post(&url).json(&json!({
            "botId": bot_id,
            "seatId": seat_id,
            "status": status,
            "ranAt": ran_at.to_rfc3339(),
            "nextRunAt": next_run_at.map(|t| t.to_rfc3339()),
        }));
        if let Some(tok) = self
            .control_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.bearer_auth(tok);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("project schedule report-run HTTP error: {e}"))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            let st = resp.status();
            let text = resp.text().await.unwrap_or_default();
            Err(format!("project schedule report-run HTTP {st}: {text}"))
        }
    }
}

pub struct AutomationQueueHandler {
    pool: PgPool,
    executor: Option<Arc<dyn BotRunExecutor>>,
    enterprise_policy: Option<Arc<EnterpriseRuntimePolicy>>,
    enterprise_sync_cfg: Option<crate::enterprise::EnterpriseSyncConfig>,
    project_schedule_bridge: Option<Arc<dyn ProjectScheduleBridge>>,
    project_reply_relay: Option<Arc<dyn ProjectReplyRelay>>,
}

impl AutomationQueueHandler {
    pub fn new(pool: PgPool, executor: Option<Arc<dyn BotRunExecutor>>) -> Self {
        Self {
            pool,
            executor,
            enterprise_policy: None,
            enterprise_sync_cfg: None,
            project_schedule_bridge: None,
            project_reply_relay: None,
        }
    }

    pub fn with_enterprise_policy(mut self, policy: Arc<EnterpriseRuntimePolicy>) -> Self {
        self.enterprise_policy = Some(policy);
        self
    }

    pub fn with_enterprise_sync_config(
        mut self,
        cfg: crate::enterprise::EnterpriseSyncConfig,
    ) -> Self {
        self.enterprise_sync_cfg = Some(cfg);
        self
    }

    pub fn with_project_schedule_bridge(mut self, bridge: Arc<dyn ProjectScheduleBridge>) -> Self {
        self.project_schedule_bridge = Some(bridge);
        self
    }

    pub fn with_project_reply_relay(mut self, relay: Arc<dyn ProjectReplyRelay>) -> Self {
        self.project_reply_relay = Some(relay);
        self
    }

    /// Configure default HTTP bridges targeting local `botseat-server` internal control endpoints.
    pub fn with_internal_callback_target(
        mut self,
        internal_server_url: String,
        control_token: Option<String>,
    ) -> Self {
        self.project_schedule_bridge = Some(Arc::new(HttpProjectScheduleBridge::new(
            internal_server_url.clone(),
            control_token.clone(),
        )));
        self.project_reply_relay = Some(Arc::new(HttpProjectReplyRelay::new(
            internal_server_url,
            control_token,
        )));
        self
    }
}

#[async_trait]
impl JobHandler for AutomationQueueHandler {
    async fn handle(&self, job: &JobRecord) -> Result<(), DbError> {
        let kind = job
            .payload
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if kind != "routine_execution" && kind != "plugin_event_routine" {
            return Ok(());
        }
        let Some(routine_id) = job
            .payload
            .get("routineId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(());
        };
        let persisted_execution_id = job
            .payload
            .get("executionId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok());
        if kind == "routine_execution" && persisted_execution_id.is_none() {
            return Ok(());
        }
        let execution_id = persisted_execution_id.unwrap_or_else(new_uuid_v7);

        // Honest deferral when no BotRunExecutor is configured yet (`P0-1`):
        // leave `routine_executions.status = 'queued'` and return retryable `unavailable`.
        let Some(executor) = self.executor.as_ref() else {
            return Err(DbError::Core(CoreError::unavailable(
                "bot_run_executor_unconfigured",
                "BotRunExecutor is not configured yet; deferring routine execution cleanly",
            )));
        };

        let r_repo = Spec005RoutineRepo::new(self.pool.clone());
        let runtime_repo = RuntimeRepo::new(self.pool.clone());
        let bot_repo = Spec005BotRepo::new(self.pool.clone());

        let Some(routine) = r_repo.get_routine(routine_id).await? else {
            return Ok(());
        };

        // Never run an execution already marked `skipped` (e.g. swept while enterprise was paused).
        // `failed` must stay runnable: the job queue retries the same execution.
        if let Some(exec_id) = persisted_execution_id {
            let cur_status: Option<String> =
                sqlx::query_scalar("SELECT status FROM routine_executions WHERE id = $1")
                    .bind(exec_id)
                    .fetch_optional(&self.pool)
                    .await?;
            if cur_status.as_deref() == Some("skipped") {
                return Ok(());
            }
        }

        let mut bot_id = routine.bot_id.or(routine.executor_bot_id);
        if bot_id.is_none()
            && let Some(cid) = routine.channel_id
        {
            bot_id = sqlx::query_scalar::<_, Uuid>(
                "SELECT bot_id FROM channel_members WHERE channel_id = $1 ORDER BY ordinal ASC LIMIT 1",
            )
            .bind(cid)
            .fetch_optional(&self.pool)
            .await?;
        }

        // Project-bound routine Fail-Closed authorization & enterprise connection gate (`Spec 024.1` Task 2.2)
        let project_id = routine
            .trigger_config
            .get("projectId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut project_seat_id = routine
            .trigger_config
            .get("seatId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if project_id.is_some()
            && project_seat_id.is_none()
            && let Some(cid) = routine.channel_id
        {
            project_seat_id = sqlx::query_scalar::<_, Option<String>>(
                "SELECT metadata->>'mySeatId' FROM channels WHERE id = $1",
            )
            .bind(cid)
            .fetch_optional(&self.pool)
            .await?
            .flatten()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        }

        // Spec 017: enforce `automation.allow_background_execution` for ALL enterprise routines
        // (both standard user routines and project schedules), pausing cleanly without deletion.
        let is_enterprise_routine = if let Some(bid) = bot_id {
            sqlx::query_scalar::<_, String>("SELECT space_type FROM bots WHERE id = $1")
                .bind(bid)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten()
                .is_some_and(|s| s.eq_ignore_ascii_case("enterprise"))
        } else {
            project_id.is_some()
        };
        if is_enterprise_routine
            && let Some(policy) = self.enterprise_policy.as_ref()
            && policy
                .check_automation(
                    true,
                    botseat_core::enterprise::AutomationOp::ExecuteBackground,
                )
                .is_err()
        {
            if let Some(exec_id) = persisted_execution_id {
                let _ = r_repo
                    .update_execution_status_with_run(
                        exec_id,
                        "skipped_paused",
                        None,
                        Some("paused_by_policy:automation_background_disabled"),
                    )
                    .await;
            }
            return Ok(());
        }

        // Spec 011 / FP-081: 4-condition fail-closed Hub preflight guard for template-derived routines.
        if is_enterprise_routine
            && let Some(sync_cfg) = self.enterprise_sync_cfg.as_ref()
            && let Err(reason) = crate::enterprise::check_scheduled_template_preflight(
                &self.pool,
                sync_cfg,
                "routine",
                &routine.id.to_string(),
                bot_id,
            )
            .await
        {
            if let Some(exec_id) = persisted_execution_id {
                let _ = r_repo
                    .update_execution_status_with_run(
                        exec_id,
                        "skipped_paused",
                        None,
                        Some(&format!("paused_by_policy:template_preflight:{reason}")),
                    )
                    .await;
            }
            return Ok(());
        }

        if let Some(ref pid) = project_id {
            if routine
                .trigger_config
                .get("pendingDelete")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                if let Some(exec_id) = persisted_execution_id {
                    let _ = r_repo
                        .update_execution_status_with_run(
                            exec_id,
                            "skipped",
                            None,
                            Some("pending_delete"),
                        )
                        .await;
                }
                return Ok(());
            }

            let skip_decision: Option<(String, Option<String>, String)> = if let Some(policy) =
                self.enterprise_policy.as_ref()
                && !policy.is_background_consumption_allowed(is_enterprise_routine)
            {
                Some((
                    "skipped_paused".to_owned(),
                    project_seat_id.clone(),
                    "enterprise_policy_paused".to_owned(),
                ))
            } else if let Some(policy) = self.enterprise_policy.as_ref()
                && policy
                    .check_automation(
                        is_enterprise_routine,
                        botseat_core::enterprise::AutomationOp::ProjectSchedule,
                    )
                    .is_err()
            {
                Some((
                    "skipped_paused".to_owned(),
                    project_seat_id.clone(),
                    "paused_by_policy:project_schedules_disabled".to_owned(),
                ))
            } else {
                match (bot_id, self.project_schedule_bridge.as_ref()) {
                    (Some(bid), Some(bridge)) => {
                        match bridge
                            .check_execution_gate(pid, routine.id, bid, project_seat_id.as_deref())
                            .await
                        {
                            Ok(ProjectScheduleGateDecision::Allowed { seat_id }) => {
                                if !seat_id.is_empty() {
                                    project_seat_id = Some(seat_id);
                                }
                                None
                            }
                            Ok(ProjectScheduleGateDecision::Skip {
                                status,
                                seat_id,
                                reason,
                            }) => {
                                Some((status, seat_id.or_else(|| project_seat_id.clone()), reason))
                            }
                            Err(err) => Some((
                                "skipped_paused".to_owned(),
                                project_seat_id.clone(),
                                format!("enterprise_gate_unreachable: {err}"),
                            )),
                        }
                    }
                    (None, _) => Some((
                        "skipped_unauthorized".to_owned(),
                        project_seat_id.clone(),
                        "primary_bot_missing".to_owned(),
                    )),
                    (_, None) => Some((
                        "skipped_paused".to_owned(),
                        project_seat_id.clone(),
                        "enterprise_schedule_bridge_unconfigured".to_owned(),
                    )),
                }
            };

            if let Some((skip_status, skip_seat_id, skip_reason)) = skip_decision {
                let err_text = format!("{skip_status}: {skip_reason}");
                if let Some(exec_id) = persisted_execution_id {
                    let _ = r_repo
                        .update_execution_status_with_run(exec_id, "skipped", None, Some(&err_text))
                        .await;
                }
                if let (Some(bridge), Some(bid), Some(sid)) = (
                    self.project_schedule_bridge.as_ref(),
                    bot_id,
                    skip_seat_id.as_deref().filter(|s| !s.is_empty()),
                ) {
                    let next_run = r_repo
                        .get_routine(routine.id)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|r| r.next_run_at);
                    if let Err(rep_err) = bridge
                        .report_run(
                            pid,
                            routine.id,
                            bid,
                            sid,
                            &skip_status,
                            Utc::now(),
                            next_run,
                        )
                        .await
                    {
                        warn!(
                            project_id = %pid,
                            routine_id = %routine.id,
                            status = %skip_status,
                            error = %rep_err,
                            "Failed reporting skipped project schedule run to Hub"
                        );
                    }
                }
                return Ok(());
            }
        }

        // Acquire `automation:<routineId>` scope lease (legally parallel with `foreground`!)
        let scope = BotLeaseScope::Automation(routine_id).as_scope_key();
        let run_id = new_uuid_v7();
        let lease = if let Some(bid) = bot_id {
            let Some(l) = runtime_repo
                .acquire_bot_lease(
                    bid,
                    &scope,
                    run_id,
                    "automation-worker",
                    AUTOMATION_LEASE_SECS,
                )
                .await?
            else {
                return Err(DbError::Core(CoreError::unavailable(
                    "routine_automation_busy",
                    format!("Routine {routine_id} automation lease is currently held"),
                )));
            };
            Some(l)
        } else {
            None
        };

        let created_run_id = if let Some(bid) = bot_id {
            let ownership_epoch = bot_repo
                .get_bot(bid)
                .await?
                .map(|b| b.ownership_epoch)
                .unwrap_or(1);
            let run = build_running_run(
                run_id,
                bid,
                ownership_epoch,
                "routine",
                routine.channel_id,
                None,
                None,
            );
            if let Err(err) = runtime_repo.insert_run(&run).await {
                if let Some(l) = lease {
                    let _ = runtime_repo
                        .release_bot_lease(l.bot_id, &scope, l.lease_token)
                        .await;
                }
                return Err(err);
            }
            Some(run_id)
        } else {
            None
        };

        if let Some(exec_id) = persisted_execution_id {
            r_repo
                .update_execution_status_with_run(exec_id, "running", created_run_id, None)
                .await?;
        }

        let hb_stop = CancellationToken::new();
        let hb_task = lease.as_ref().map(|l| {
            spawn_lease_heartbeat(
                self.pool.clone(),
                l.bot_id,
                scope.clone(),
                l.lease_token,
                AUTOMATION_LEASE_SECS,
                AUTOMATION_HEARTBEAT_INTERVAL,
                hb_stop.clone(),
            )
        });

        let event_payload = job
            .payload
            .get("promptBlock")
            .or_else(|| {
                job.payload
                    .get("eventPayload")
                    .and_then(|v| v.get("promptBlock"))
            })
            .or_else(|| job.payload.get("eventPayload"))
            .cloned();
        let exec_res = executor
            .execute_routine_turn(RoutineTurnRequest {
                run_id,
                routine_id,
                execution_id,
                bot_id,
                channel_id: routine.channel_id,
                prompt: routine.prompt.clone(),
                event_payload,
            })
            .await;

        hb_stop.cancel();
        if let Some(task) = hb_task {
            let _ = task.await;
        }

        let report_outcome: Option<&'static str>;
        let final_res = match exec_res {
            Ok(outcome) => {
                // Project routine reply bridge (`Spec 024.1` Task 2.2):
                // forward the primary bot's non-empty output posted into the local project channel
                // to Hub project chat even though the routine run was not `@`-triggered.
                let mut relay_err_opt: Option<String> = None;
                if let (Some(pid), Some(cid), Some(bid), Some(relay)) = (
                    project_id.as_deref(),
                    routine.channel_id,
                    bot_id,
                    self.project_reply_relay.as_ref(),
                ) {
                    let rows = sqlx::query(
                        r#"
                        SELECT id, content
                        FROM channel_messages
                        WHERE source_run_id = $1 AND sender_kind = 'agent'
                        ORDER BY created_at ASC
                        "#,
                    )
                    .bind(run_id)
                    .fetch_all(&self.pool)
                    .await?;
                    let mut to_relay: Vec<(Option<Uuid>, String)> = Vec::new();
                    for row in rows {
                        let mid: Uuid = row.try_get("id")?;
                        let content: String = row.try_get("content")?;
                        let trimmed = content.trim();
                        if !trimmed.is_empty() && trimmed != "(pass)" {
                            to_relay.push((Some(mid), trimmed.to_owned()));
                        }
                    }
                    if to_relay.is_empty()
                        && let Some(text) = outcome
                            .result_summary
                            .as_ref()
                            .and_then(|v| v.get("text"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && *s != "(pass)")
                    {
                        to_relay.push((None, text.to_owned()));
                    }
                    for (mid_opt, text) in to_relay {
                        if let Err(err) = relay
                            .relay_primary_bot_reply(pid, bid, cid, mid_opt, run_id, &text)
                            .await
                        {
                            warn!(
                                project_id = %pid,
                                routine_id = %routine.id,
                                run_id = %run_id,
                                error = %err,
                                "Failed relaying project routine primary-bot output to Hub"
                            );
                            relay_err_opt = Some(err);
                            break;
                        }
                    }
                }

                if let Some(relay_err) = relay_err_opt {
                    if let Some(rid) = created_run_id {
                        let _ = runtime_repo
                            .update_run_status(
                                rid,
                                "failed",
                                outcome.result_summary,
                                Some(&relay_err),
                            )
                            .await;
                    }
                    if let Some(exec_id) = persisted_execution_id {
                        let _ = r_repo
                            .update_execution_status_with_run(
                                exec_id,
                                "failed",
                                created_run_id,
                                Some(&relay_err),
                            )
                            .await;
                    }
                    report_outcome = Some("failed");
                    Ok(())
                } else {
                    if let Some(rid) = created_run_id {
                        let _ = runtime_repo
                            .update_run_status(rid, "completed", outcome.result_summary, None)
                            .await?;
                    }
                    if let Some(exec_id) = persisted_execution_id {
                        r_repo
                            .update_execution_status_with_run(
                                exec_id,
                                "completed",
                                created_run_id,
                                None,
                            )
                            .await?;
                    }
                    report_outcome = Some("succeeded");
                    Ok(())
                }
            }
            Err(err) => {
                let err_msg = err.to_string();
                if let Some(rid) = created_run_id {
                    let _ = runtime_repo
                        .update_run_status(rid, "failed", None, Some(&err_msg))
                        .await;
                }
                if let Some(exec_id) = persisted_execution_id {
                    let _ = r_repo
                        .update_execution_status_with_run(
                            exec_id,
                            "failed",
                            created_run_id,
                            Some(&err_msg),
                        )
                        .await;
                }
                report_outcome = Some("failed");
                Err(err)
            }
        };

        if let (Some(pid), Some(rep_status), Some(bridge), Some(bid), Some(sid)) = (
            project_id.as_deref(),
            report_outcome,
            self.project_schedule_bridge.as_ref(),
            bot_id,
            project_seat_id.as_deref().filter(|s| !s.is_empty()),
        ) {
            let next_run = r_repo
                .get_routine(routine.id)
                .await
                .ok()
                .flatten()
                .and_then(|r| r.next_run_at);
            if let Err(err) = bridge
                .report_run(pid, routine.id, bid, sid, rep_status, Utc::now(), next_run)
                .await
            {
                warn!(
                    project_id = %pid,
                    routine_id = %routine.id,
                    status = %rep_status,
                    error = %err,
                    "Failed reporting project schedule run result to Hub"
                );
            }
        }

        if let Some(l) = lease {
            let _ = runtime_repo
                .release_bot_lease(l.bot_id, &scope, l.lease_token)
                .await;
        }
        final_res
    }
}
