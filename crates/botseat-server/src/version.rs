//! Version declaration, server update orchestration, busy-bots queries, and internal
//! collaboration endpoints (Spec 004 `FP-019` / `docs/api-contracts.md` §2).

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Extension, Query, State};
use axum::http::{HeaderMap, StatusCode};
use botseat_core::enums::JobQueueName;
use botseat_core::event_topics;
use botseat_core::ids::{new_uuid_v7, sha256_hex};
use botseat_core::models::{EnqueueJob, NewEvent};
use botseat_db::{EventLogRepo, JobQueueRepo};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::config::ServerConfig;
use crate::error::{ApiError, ApiResult};
use crate::host_telemetry::HostTelemetryReader;
use crate::state::AppState;

/// `GET /api/v0/system/version` payload.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemVersionView {
    pub release_version: String,
    pub api_protocol_version: String,
    pub minimum_client_version: String,
    pub maximum_client_version_exclusive: String,
    pub recommended_client_version: String,
    pub update_channel: String,
    pub server_kind: String,
    pub instance_capabilities: Vec<String>,
}

pub fn build_system_version(config: &ServerConfig, update_channel: &str) -> SystemVersionView {
    SystemVersionView {
        release_version: config.release_version.clone(),
        api_protocol_version: config.api_protocol_version.clone(),
        minimum_client_version: config.minimum_client_version.clone(),
        maximum_client_version_exclusive: config.maximum_client_version_exclusive.clone(),
        recommended_client_version: config.recommended_client_version.clone(),
        update_channel: update_channel.to_owned(),
        server_kind: config.space_env.server_kind.as_str().to_owned(),
        instance_capabilities: config.instance_capabilities(),
    }
}

/// In-memory coordination state between `/api/v0/system/update*` and the host `UpdateAgent`.
#[derive(Debug, Default)]
pub struct UpdateOrchestrationState {
    inner: Mutex<UpdateOrchestrationInner>,
}

#[derive(Debug, Default)]
struct UpdateOrchestrationInner {
    channel_override: Option<String>,
    agent_last_seen: Option<Instant>,
    current_request: Option<ServerUpdateRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerUpdateRequest {
    pub request_id: Uuid,
    pub status: String,
    pub phase: String,
    pub message: Option<String>,
    pub job_id: Option<String>,
    pub target_channel: String,
    pub requested_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerUpdateView {
    pub current_version: String,
    pub agent_available: bool,
    pub update_channel: String,
    pub request: Option<ServerUpdateRequest>,
}

impl UpdateOrchestrationState {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn effective_channel(&self, default_channel: &str) -> String {
        let guard = self.inner.lock().await;
        guard
            .channel_override
            .clone()
            .unwrap_or_else(|| default_channel.to_owned())
    }

    pub async fn set_channel(&self, channel: String) {
        let mut guard = self.inner.lock().await;
        guard.channel_override = Some(channel);
    }

    pub async fn view(&self, config: &ServerConfig) -> ServerUpdateView {
        let guard = self.inner.lock().await;
        let agent_available = guard
            .agent_last_seen
            .is_some_and(|ts| ts.elapsed() < Duration::from_secs(15));
        let update_channel = guard
            .channel_override
            .clone()
            .unwrap_or_else(|| config.default_update_channel.clone());
        ServerUpdateView {
            current_version: config.release_version.clone(),
            agent_available,
            update_channel,
            request: guard.current_request.clone(),
        }
    }

    pub async fn enqueue_request(&self, config: &ServerConfig) -> ServerUpdateView {
        let mut guard = self.inner.lock().await;
        let now = Utc::now();
        let update_channel = guard
            .channel_override
            .clone()
            .unwrap_or_else(|| config.default_update_channel.clone());
        let req = ServerUpdateRequest {
            request_id: new_uuid_v7(),
            status: "queued".to_owned(),
            phase: "pending".to_owned(),
            message: Some("Update queued for host UpdateAgent".to_owned()),
            job_id: None,
            target_channel: update_channel.clone(),
            requested_at: now,
            updated_at: now,
        };
        guard.current_request = Some(req.clone());
        let agent_available = guard
            .agent_last_seen
            .is_some_and(|ts| ts.elapsed() < Duration::from_secs(15));
        ServerUpdateView {
            current_version: config.release_version.clone(),
            agent_available,
            update_channel,
            request: Some(req),
        }
    }

    pub async fn agent_heartbeat(
        &self,
        report: UpdateAgentHeartbeat,
    ) -> Option<ServerUpdateRequest> {
        let mut guard = self.inner.lock().await;
        guard.agent_last_seen = Some(Instant::now());
        if let (Some(req_id), Some(cur)) = (report.request_id, guard.current_request.as_mut())
            && cur.request_id == req_id
        {
            if let Some(status) = report.status {
                cur.status = status;
            }
            if let Some(phase) = report.phase {
                cur.phase = phase;
            }
            if report.message.is_some() {
                cur.message = report.message;
            }
            if report.job_id.is_some() {
                cur.job_id = report.job_id;
            }
            cur.updated_at = Utc::now();
        }
        guard.current_request.clone()
    }
}

/// `GET /api/v0/system/version` (unauthenticated).
pub async fn get_system_version(State(state): State<AppState>) -> Json<SystemVersionView> {
    let channel = state.current_update_channel().await;
    Json(build_system_version(&state.config, &channel))
}

/// `GET /api/v0/system/update`.
pub async fn get_system_update(State(state): State<AppState>) -> Json<ServerUpdateView> {
    Json(state.update_state.view(&state.config).await)
}

/// `POST /api/v0/system/update` (owner session + explicit `Authorization: Bearer`, else `403 update_auth_required`).
pub async fn post_system_update(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
) -> ApiResult<(StatusCode, Json<ServerUpdateView>)> {
    require_explicit_owner_bearer(&auth)?;
    let view = state.update_state.enqueue_request(&state.config).await;
    Ok((StatusCode::ACCEPTED, Json(view)))
}

/// `GET /api/v0/system/update-channel`.
pub async fn get_update_channel(State(state): State<AppState>) -> Json<Value> {
    let channel = state.current_update_channel().await;
    Json(json!({ "updateChannel": channel }))
}

#[derive(Debug, Deserialize)]
pub struct PutUpdateChannelBody {
    pub channel: String,
}

/// `PUT /api/v0/system/update-channel` (owner + explicit Bearer; invalid -> `400 invalid_channel`).
pub async fn put_update_channel(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Json(body): Json<PutUpdateChannelBody>,
) -> ApiResult<Json<Value>> {
    require_explicit_owner_bearer(&auth)?;
    if !matches!(body.channel.as_str(), "stable" | "beta") {
        return Err(ApiError::bad_request(
            "invalid_channel",
            "Update channel must be 'stable' or 'beta'",
        ));
    }
    state.update_state.set_channel(body.channel.clone()).await;
    Ok(Json(json!({ "updateChannel": body.channel })))
}

fn require_explicit_owner_bearer(auth: &AuthContext) -> ApiResult<()> {
    if !auth.is_owner || !auth.explicit_bearer {
        return Err(ApiError::forbidden(
            "update_auth_required",
            "Server update operations require an owner session with an explicit Authorization: Bearer header",
        ));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAgentHeartbeat {
    pub request_id: Option<Uuid>,
    pub status: Option<String>,
    pub phase: Option<String>,
    pub message: Option<String>,
    pub job_id: Option<String>,
}

/// `POST /api/internal/system/update-agent` (internal control token).
pub async fn post_internal_update_agent(
    State(state): State<AppState>,
    Json(report): Json<UpdateAgentHeartbeat>,
) -> Json<Value> {
    let request = state.update_state.agent_heartbeat(report).await;
    Json(json!({ "request": request }))
}

/// `GET /api/v0/system/activity`.
/// Shared host sampler (Spec 012.1 requirement 1); no background collector.
static HOST_TELEMETRY: LazyLock<HostTelemetryReader> = LazyLock::new(HostTelemetryReader::new);

pub async fn get_system_activity(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let active_runs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM runs WHERE status IN ('queued', 'running')",
    )
    .fetch_one(&state.pool)
    .await?;
    let active_rounds: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM channel_rounds WHERE status IN ('queued', 'running')",
    )
    .fetch_one(&state.pool)
    .await?;
    let queued_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM job_queue WHERE status IN ('queued', 'running')",
    )
    .fetch_one(&state.pool)
    .await?;

    let host = HOST_TELEMETRY.read(&state.config.asset_root).await;

    Ok(Json(json!({
        "activeRuns": active_runs,
        "activeRounds": active_rounds,
        "queuedJobs": queued_jobs,
        "busy": active_runs > 0 || active_rounds > 0,
        "generatedAt": Utc::now().to_rfc3339(),
        "sampledAt": host.sampled_at.to_rfc3339(),
        "cpuPercent": host.cpu_percent,
        "memoryPercent": host.memory_percent,
        "diskPercent": host.disk_percent,
    })))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BusyBotEntry {
    pub bot_id: Uuid,
    pub name: String,
    pub run_ids: Vec<Uuid>,
}

async fn query_busy_bots(state: &AppState) -> ApiResult<Vec<BusyBotEntry>> {
    let rows = sqlx::query(
        r#"
        SELECT r.bot_id,
               b.name,
               ARRAY_AGG(r.id ORDER BY r.created_at ASC) AS run_ids,
               MIN(COALESCE(r.started_at, r.created_at)) AS earliest_start
        FROM runs r
        INNER JOIN bots b ON b.id = r.bot_id
        WHERE r.status IN ('queued', 'running')
        GROUP BY r.bot_id, b.name
        ORDER BY earliest_start ASC
        "#,
    )
    .fetch_all(&state.pool)
    .await?;

    let mut bots = Vec::with_capacity(rows.len());
    for row in rows {
        bots.push(BusyBotEntry {
            bot_id: row.try_get("bot_id")?,
            name: row.try_get("name")?,
            run_ids: row.try_get("run_ids")?,
        });
    }
    Ok(bots)
}

/// `GET /api/v0/system/busy-bots` and `GET /api/internal/busy-bots`.
pub async fn get_busy_bots(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let bots = query_busy_bots(&state).await?;
    Ok(Json(json!({ "bots": bots })))
}

// ----------------------------------------------------------------------------
// Internal collaboration endpoints (`docs/api-contracts.md` §2)
// ----------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellCompletionPayload {
    pub run_id: Option<Uuid>,
    pub bot_id: Uuid,
    #[serde(default)]
    pub channel_id: Option<Uuid>,
    pub shell_id: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub output_tail: Option<String>,
    #[serde(default)]
    pub elapsed_ms: Option<u64>,
    #[serde(default)]
    pub wake_bot: bool,
}

/// `POST /api/internal/shell-completions` (verifies `x-botseat-computer-id` & `x-botseat-control-epoch`,
/// enforces permanent PG17 idempotency per `(bot_id, shell_id)`, defers while the originating run is
/// still `running`, and ignores stopped/cancelled/awaited shells).
pub async fn post_internal_shell_completions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<ShellCompletionPayload>,
) -> ApiResult<(axum::http::StatusCode, Json<Value>)> {
    if let (Some(comp_id_str), Some(epoch_str)) = (
        headers
            .get("x-botseat-computer-id")
            .and_then(|v| v.to_str().ok()),
        headers
            .get("x-botseat-control-epoch")
            .and_then(|v| v.to_str().ok()),
    ) {
        let computer_id = Uuid::parse_str(comp_id_str.trim())
            .map_err(|_| ApiError::bad_request("invalid_request", "Invalid computer ID header"))?;
        let epoch = epoch_str.trim().parse::<i64>().map_err(|_| {
            ApiError::bad_request("invalid_request", "Invalid control epoch header")
        })?;
        let current_epoch: Option<i64> =
            sqlx::query_scalar("SELECT control_epoch FROM computers WHERE id = $1")
                .bind(computer_id)
                .fetch_optional(&state.pool)
                .await?;
        if let Some(cur) = current_epoch
            && epoch < cur
        {
            return Err(ApiError::conflict(
                "stale_control_epoch",
                "Shell completion callback carries a stale control epoch",
            ));
        }
    }

    let dedupe_key = format!("shell-completion:{}:{}", payload.bot_id, payload.shell_id);
    let output_tail = payload
        .output_tail
        .as_deref()
        .or(payload.summary.as_deref())
        .unwrap_or_default()
        .to_owned();
    let status_str = payload
        .status
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if payload.exit_code == Some(0) {
                "completed"
            } else {
                "failed"
            }
        })
        .to_owned();

    let mut tx = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(&dedupe_key)
        .execute(&mut *tx)
        .await?;

    let mut run_status_opt: Option<String> = None;
    let mut run_origin_opt: Option<String> = None;
    let mut run_channel_id: Option<Uuid> = None;
    let mut suppressed_or_awaited = false;

    if let Some(run_id) = payload.run_id {
        if let Some(run_row) =
            sqlx::query("SELECT status, origin, channel_id FROM runs WHERE id = $1")
                .bind(run_id)
                .fetch_optional(&mut *tx)
                .await?
        {
            let r_status: String = run_row.try_get("status")?;
            let r_origin: String = run_row.try_get("origin")?;
            let r_channel: Option<Uuid> = run_row.try_get("channel_id")?;

            // If this is a revival callback (`wake_bot = true`) and the originating turn is STILL
            // running, defer delivery so the bot can consume the shell via `AwaitShell` in-turn.
            if payload.wake_bot && r_status == "running" {
                tx.rollback().await?;
                return Ok((
                    axum::http::StatusCode::ACCEPTED,
                    Json(json!({ "ok": true, "deferred": true })),
                ));
            }
            run_status_opt = Some(r_status);
            run_origin_opt = Some(r_origin);
            run_channel_id = r_channel;
        }

        let item_suppressed: Option<bool> = sqlx::query_scalar(
            r#"
            SELECT COALESCE(
                (payload->>'revivalSuppressed')::boolean,
                false
            ) OR COALESCE(
                (payload->>'awaited')::boolean,
                false
            )
            FROM run_items
            WHERE run_id = $1
              AND payload->>'shellId' = $2
            ORDER BY sequence DESC
            LIMIT 1
            "#,
        )
        .bind(run_id)
        .bind(&payload.shell_id)
        .fetch_optional(&mut *tx)
        .await?;
        suppressed_or_awaited = item_suppressed.unwrap_or(false)
            || run_status_opt.as_deref() == Some("cancelled")
            || status_str == "stopped";

        let item_status =
            if run_status_opt.as_deref() == Some("cancelled") || status_str == "stopped" {
                "cancelled"
            } else {
                "completed"
            };
        let item_payload = json!({
            "shellId": payload.shell_id,
            "exitCode": payload.exit_code,
            "summary": payload.summary.as_deref().unwrap_or(output_tail.as_str()),
            "outputTail": output_tail,
            "status": status_str,
            "background": true,
        });

        // Update existing running background shell `run_item` in place so `backgroundWorkPending`
        // accurately clears instead of leaving an orphaned running row alongside a duplicate row.
        let updated = sqlx::query(
            r#"
            UPDATE run_items
            SET status = $4,
                payload = COALESCE(payload, '{}'::jsonb) || $3::jsonb,
                updated_at = now()
            WHERE run_id = $1
              AND kind IN ('command', 'tool')
              AND status IN ('queued', 'running')
              AND payload->>'shellId' = $2
            "#,
        )
        .bind(run_id)
        .bind(&payload.shell_id)
        .bind(&item_payload)
        .bind(item_status)
        .execute(&mut *tx)
        .await?;

        if updated.rows_affected() == 0 {
            let already_exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM run_items WHERE run_id = $1 AND payload->>'shellId' = $2)",
            )
            .bind(run_id)
            .bind(&payload.shell_id)
            .fetch_one(&mut *tx)
            .await?;
            if !already_exists {
                let next_seq: i32 = sqlx::query_scalar(
                    "SELECT COALESCE(MAX(sequence), 0) + 1 FROM run_items WHERE run_id = $1",
                )
                .bind(run_id)
                .fetch_one(&mut *tx)
                .await?;

                sqlx::query(
                    r#"
                    INSERT INTO run_items (id, run_id, sequence, kind, status, payload, created_at, updated_at)
                    VALUES ($1, $2, $3, 'command', $4, $5, now(), now())
                    "#,
                )
                .bind(new_uuid_v7())
                .bind(run_id)
                .bind(next_seq)
                .bind(item_status)
                .bind(&item_payload)
                .execute(&mut *tx)
                .await?;
            }
        }

        // Only clear `runs.background_work_pending` once no other background shell items remain running
        let any_bg_remaining: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1
                FROM run_items
                WHERE run_id = $1
                  AND kind IN ('command', 'tool')
                  AND status IN ('queued', 'running')
                  AND (
                      COALESCE((payload->>'background')::boolean, false) = true
                      OR payload ? 'shellId'
                  )
            )
            "#,
        )
        .bind(run_id)
        .fetch_one(&mut *tx)
        .await?;

        sqlx::query(
            "UPDATE runs SET background_work_pending = $2, updated_at = now() WHERE id = $1",
        )
        .bind(run_id)
        .bind(any_bg_remaining)
        .execute(&mut *tx)
        .await?;

        EventLogRepo::append_in_tx(
            &mut tx,
            &NewEvent {
                topic: event_topics::RUN_ITEM_COMPLETED.to_owned(),
                entity_id: Some(run_id.to_string()),
                payload: json!({
                    "runId": run_id,
                    "botId": payload.bot_id,
                    "shellId": payload.shell_id,
                    "exitCode": payload.exit_code,
                    "status": status_str,
                }),
            },
        )
        .await?;
    }

    let mut enqueued = false;
    let mut duplicate = false;
    let mut ignored = false;

    if payload.wake_bot {
        // Also check across any run for this bot whether `AwaitShell` or stop already suppressed this shell.
        if !suppressed_or_awaited {
            let bot_item_suppressed: Option<bool> = sqlx::query_scalar(
                r#"
                SELECT EXISTS(
                    SELECT 1
                    FROM run_items ri
                    INNER JOIN runs r ON r.id = ri.run_id
                    WHERE r.bot_id = $1
                      AND ri.payload->>'shellId' = $2
                      AND (
                          r.status = 'cancelled'
                          OR COALESCE((ri.payload->>'revivalSuppressed')::boolean, false) = true
                          OR COALESCE((ri.payload->>'awaited')::boolean, false) = true
                      )
                )
                "#,
            )
            .bind(payload.bot_id)
            .bind(&payload.shell_id)
            .fetch_optional(&mut *tx)
            .await?;
            suppressed_or_awaited = bot_item_suppressed.unwrap_or(false) || status_str == "stopped";
        }

        if suppressed_or_awaited {
            ignored = true;
        } else {
            // Permanent idempotency check across ALL job statuses (`queued`, `running`, `completed`, `cancelled`, `dead`).
            let already_enqueued: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM job_queue WHERE queue_name = 'bot-wake' AND dedupe_key = $1)",
            )
            .bind(&dedupe_key)
            .fetch_one(&mut *tx)
            .await?;

            if already_enqueued {
                duplicate = true;
            } else {
                let bot_active: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM bots WHERE id = $1 AND status = 'active' AND archived_at IS NULL)",
                )
                .bind(payload.bot_id)
                .fetch_one(&mut *tx)
                .await?;

                let target_channel_id: Option<Uuid> =
                    if let Some(cid) = payload.channel_id.or(run_channel_id) {
                        sqlx::query_scalar(
                            "SELECT id FROM channels WHERE id = $1 AND archived_at IS NULL",
                        )
                        .bind(cid)
                        .fetch_optional(&mut *tx)
                        .await?
                    } else {
                        sqlx::query_scalar(
                            r#"
                        SELECT c.id
                        FROM channels c
                        INNER JOIN channel_members cm ON cm.channel_id = c.id
                        WHERE c.kind = 'bot_dm'
                          AND c.archived_at IS NULL
                          AND cm.bot_id = $1
                        ORDER BY c.created_at ASC
                        LIMIT 1
                        "#,
                        )
                        .bind(payload.bot_id)
                        .fetch_optional(&mut *tx)
                        .await?
                    };

                let Some(channel_id) = target_channel_id.filter(|_| bot_active) else {
                    tx.commit().await?;
                    state.wakeup.notify();
                    return Ok((
                        axum::http::StatusCode::OK,
                        Json(json!({
                            "ok": true,
                            "enqueued": false,
                            "duplicate": false,
                            "ignored": true,
                        })),
                    ));
                };
                {
                    let routine_info: Option<(String, String)> =
                        if matches!(run_origin_opt.as_deref(), Some("routine" | "automation"))
                            && let Some(rid) = payload.run_id
                        {
                            sqlx::query(
                                r#"
                            SELECT rt.name, rt.slug
                            FROM routine_executions re
                            INNER JOIN routines rt ON rt.id = re.routine_id
                            WHERE re.run_id = $1
                            LIMIT 1
                            "#,
                            )
                            .bind(rid)
                            .fetch_optional(&mut *tx)
                            .await?
                            .and_then(|r| Some((r.try_get("name").ok()?, r.try_get("slug").ok()?)))
                        } else {
                            None
                        };

                    let prompt = botseat_core::sandbox::render_shell_revival_prompt(
                        payload.command.as_deref(),
                        &status_str,
                        payload.exit_code,
                        payload.elapsed_ms.unwrap_or(0),
                        &output_tail,
                        routine_info.as_ref().map(|(n, s)| (n.as_str(), s.as_str())),
                    );

                    let mut job = EnqueueJob::new(
                        JobQueueName::BotWake,
                        json!({
                            "kind": "shell_completion",
                            "botId": payload.bot_id,
                            "channelId": channel_id,
                            "sourceRunId": payload.run_id,
                            "shellId": payload.shell_id,
                            "command": payload.command,
                            "status": status_str,
                            "exitCode": payload.exit_code,
                            "outputTail": output_tail,
                            "elapsedMs": payload.elapsed_ms.unwrap_or(0),
                            "routineOrigin": routine_info.is_some(),
                            "prompt": prompt,
                            "replacePrompt": true,
                        }),
                    );
                    job.dedupe_key = Some(dedupe_key.clone());
                    let inserted = JobQueueRepo::enqueue_deduped_in_tx(&mut tx, &job).await?;
                    enqueued = inserted.is_some();
                    duplicate = inserted.is_none();

                    if enqueued && let Some(run_id) = payload.run_id {
                        let _ = sqlx::query(
                            r#"
                            UPDATE run_items
                            SET payload = COALESCE(payload, '{}'::jsonb) || '{"revivalEnqueued": true}'::jsonb,
                                updated_at = now()
                            WHERE run_id = $1
                              AND payload->>'shellId' = $2
                            "#,
                        )
                        .bind(run_id)
                        .bind(&payload.shell_id)
                        .execute(&mut *tx)
                        .await;
                    }
                }
            }
        }
    }

    tx.commit().await?;
    state.wakeup.notify();

    Ok((
        axum::http::StatusCode::OK,
        Json(json!({
            "ok": true,
            "enqueued": enqueued,
            "duplicate": duplicate,
            "ignored": ignored,
        })),
    ))
}

#[derive(Debug, Deserialize)]
pub struct AutomationEventOwner {
    pub kind: String,
    pub id: Uuid,
}

#[derive(Debug, Deserialize)]
pub struct AutomationEventRequest {
    pub owner: AutomationEventOwner,
    pub event: Value,
}

/// `POST /api/internal/automation-events` (triggers matching event-driven routines).
pub async fn post_internal_automation_events(
    State(state): State<AppState>,
    Json(req): Json<AutomationEventRequest>,
) -> ApiResult<Json<Value>> {
    if !matches!(req.owner.kind.as_str(), "bot" | "group") {
        return Err(ApiError::bad_request(
            "invalid_request",
            "owner.kind must be 'bot' or 'group'",
        ));
    }

    let routine_rows = if req.owner.kind == "bot" {
        sqlx::query(
            r#"
            SELECT r.id, r.current_revision, rr.id AS revision_id
            FROM routines r
            LEFT JOIN routine_revisions rr
              ON rr.routine_id = r.id AND rr.revision = r.current_revision
            WHERE r.enabled = true
              AND r.schedule_kind = 'event'
              AND r.bot_id = $1
            "#,
        )
        .bind(req.owner.id)
        .fetch_all(&state.pool)
        .await?
    } else {
        sqlx::query(
            r#"
            SELECT r.id, r.current_revision, rr.id AS revision_id
            FROM routines r
            LEFT JOIN routine_revisions rr
              ON rr.routine_id = r.id AND rr.revision = r.current_revision
            WHERE r.enabled = true
              AND r.schedule_kind = 'event'
              AND r.channel_id = $1
            "#,
        )
        .bind(req.owner.id)
        .fetch_all(&state.pool)
        .await?
    };

    let mut executions = Vec::new();
    let queue = JobQueueRepo::new(state.pool.clone());

    for row in routine_rows {
        let routine_id: Uuid = row.try_get("id")?;
        let revision_id: Option<Uuid> = row.try_get("revision_id")?;
        let Some(rev_id) = revision_id else {
            continue;
        };

        let exec_id = new_uuid_v7();
        sqlx::query(
            r#"
            INSERT INTO routine_executions (
                id, routine_id, routine_revision_id, kind, status, created_at
            )
            VALUES ($1, $2, $3, 'scheduled', 'queued', now())
            "#,
        )
        .bind(exec_id)
        .bind(routine_id)
        .bind(rev_id)
        .execute(&state.pool)
        .await?;

        let _ = queue
            .enqueue(&EnqueueJob::new(
                JobQueueName::Automation,
                json!({
                    "routineId": routine_id,
                    "executionId": exec_id,
                    "event": req.event,
                }),
            ))
            .await;

        executions.push(json!({
            "id": exec_id,
            "routineId": routine_id,
            "status": "queued",
        }));
    }

    Ok(Json(json!({ "executions": executions })))
}

/// `POST /api/internal/models/authorize-step` (proxies to enterprise Hub; 503 if unconfigured).
pub async fn post_internal_models_authorize_step(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> ApiResult<Json<Value>> {
    let Some(hub_url) = state.config.space_env.hub_url.as_deref() else {
        return Err(ApiError::unavailable(
            "enterprise_hub_not_configured",
            "Enterprise Hub URL is not configured",
        ));
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| ApiError::unavailable("enterprise_hub_unreachable", e.to_string()))?;

    let mut req_builder = client
        .post(format!(
            "{}/api/v1/internal/models/authorize-step",
            hub_url.trim_end_matches('/')
        ))
        .json(&body);
    if let Some(tok) = state.config.space_env.hub_instance_token.as_deref() {
        req_builder = req_builder.bearer_auth(tok);
    }

    let resp = req_builder.send().await.map_err(|_| {
        ApiError::unavailable(
            "hub_unreachable_fail_closed",
            "Failed to contact Enterprise Hub for step authorization",
        )
    })?;

    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(ApiError::forbidden(
            "model_step_authorization_denied",
            format!("Hub rejected model authorization ({code}): {text}"),
        ));
    }

    let parsed: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "authorized": true }));
    Ok(Json(parsed))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineRegisterRequest {
    pub owner_user_id: String,
    pub machine_id: Uuid,
    pub device_kind: String,
    pub hardware_fingerprint: String,
    pub display_name: String,
    pub transport: String,
    pub bridge_url: Option<String>,
    pub credential: Option<String>,
    pub auth_session_id: Option<String>,
    #[serde(default)]
    pub capabilities: Value,
}

/// `POST /api/internal/machines/register` -> upserts `75 host_machines`.
pub async fn post_internal_machines_register(
    State(state): State<AppState>,
    Json(req): Json<MachineRegisterRequest>,
) -> ApiResult<Json<Value>> {
    if !matches!(req.device_kind.as_str(), "desktop" | "mobile") {
        return Err(ApiError::bad_request(
            "invalid_request",
            "deviceKind must be 'desktop' or 'mobile'",
        ));
    }

    let fp_hash = sha256_hex(req.hardware_fingerprint.as_bytes());
    let cred_hash = sha256_hex(req.credential.as_deref().unwrap_or("default").as_bytes());
    let row_id = new_uuid_v7();
    let caps = if req.capabilities.is_null() {
        json!({})
    } else {
        req.capabilities
    };

    let row = sqlx::query(
        r#"
        INSERT INTO host_machines (
            id, owner_user_id, machine_id, device_kind, hardware_fingerprint_hash,
            display_name, transport, bridge_url, credential_hash, auth_session_id,
            enabled, capabilities, last_seen_at, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, true, $11, now(), now(), now())
        ON CONFLICT (machine_id) DO UPDATE SET
            display_name = EXCLUDED.display_name,
            transport = EXCLUDED.transport,
            bridge_url = EXCLUDED.bridge_url,
            capabilities = EXCLUDED.capabilities,
            enabled = true,
            last_seen_at = now(),
            updated_at = now()
        RETURNING id, machine_id, display_name, device_kind, enabled, last_seen_at
        "#,
    )
    .bind(row_id)
    .bind(&req.owner_user_id)
    .bind(req.machine_id)
    .bind(&req.device_kind)
    .bind(&fp_hash)
    .bind(&req.display_name)
    .bind(&req.transport)
    .bind(&req.bridge_url)
    .bind(&cred_hash)
    .bind(&req.auth_session_id)
    .bind(&caps)
    .fetch_one(&state.pool)
    .await?;

    Ok(Json(json!({
        "id": row.try_get::<Uuid, _>("id")?,
        "machineId": row.try_get::<Uuid, _>("machine_id")?,
        "displayName": row.try_get::<String, _>("display_name")?,
        "deviceKind": row.try_get::<String, _>("device_kind")?,
        "enabled": row.try_get::<bool, _>("enabled")?,
        "lastSeenAt": row.try_get::<Option<DateTime<Utc>>, _>("last_seen_at")?,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineObserveRequest {
    pub machine_id: Uuid,
    pub enabled: Option<bool>,
    pub capabilities: Option<Value>,
}

/// `POST /api/internal/machines/observe`.
pub async fn post_internal_machines_observe(
    State(state): State<AppState>,
    Json(req): Json<MachineObserveRequest>,
) -> ApiResult<Json<Value>> {
    let updated = sqlx::query(
        r#"
        UPDATE host_machines
        SET enabled = COALESCE($2, enabled),
            capabilities = COALESCE($3, capabilities),
            last_seen_at = now(),
            updated_at = now()
        WHERE machine_id = $1
        RETURNING id, machine_id, enabled, last_seen_at
        "#,
    )
    .bind(req.machine_id)
    .bind(req.enabled)
    .bind(&req.capabilities)
    .fetch_optional(&state.pool)
    .await?;

    let Some(row) = updated else {
        return Err(ApiError::not_found(
            "machine_not_found",
            "Host machine not registered",
        ));
    };

    Ok(Json(json!({
        "id": row.try_get::<Uuid, _>("id")?,
        "machineId": row.try_get::<Uuid, _>("machine_id")?,
        "enabled": row.try_get::<bool, _>("enabled")?,
        "lastSeenAt": row.try_get::<Option<DateTime<Utc>>, _>("last_seen_at")?,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreferredMachineQuery {
    pub bot_id: Uuid,
    pub channel_id: Option<Uuid>,
}

/// `GET /api/internal/machines/preferred?botId=<UUID>&channelId=<UUID?>`.
pub async fn get_internal_machines_preferred(
    State(state): State<AppState>,
    Query(query): Query<PreferredMachineQuery>,
) -> ApiResult<Json<Value>> {
    let owner_user_id: Option<String> =
        sqlx::query_scalar("SELECT owner_user_id FROM bots WHERE id = $1")
            .bind(query.bot_id)
            .fetch_optional(&state.pool)
            .await?;

    let Some(owner_id) = owner_user_id else {
        return Err(ApiError::not_found("bot_not_found", "Bot not found"));
    };

    let row = sqlx::query(
        r#"
        SELECT id, machine_id, display_name, device_kind, transport, bridge_url, capabilities, last_seen_at
        FROM host_machines
        WHERE owner_user_id = $1
          AND enabled = true
        ORDER BY (device_kind = 'desktop') DESC, last_seen_at DESC NULLS LAST
        LIMIT 1
        "#,
    )
    .bind(&owner_id)
    .fetch_optional(&state.pool)
    .await?;

    let machine = match row {
        Some(r) => json!({
            "id": r.try_get::<Uuid, _>("id")?,
            "machineId": r.try_get::<Uuid, _>("machine_id")?,
            "displayName": r.try_get::<String, _>("display_name")?,
            "deviceKind": r.try_get::<String, _>("device_kind")?,
            "transport": r.try_get::<String, _>("transport")?,
            "bridgeUrl": r.try_get::<Option<String>, _>("bridge_url")?,
            "capabilities": r.try_get::<Value, _>("capabilities")?,
            "lastSeenAt": r.try_get::<Option<DateTime<Utc>>, _>("last_seen_at")?,
        }),
        None => Value::Null,
    };

    Ok(Json(json!({
        "botId": query.bot_id,
        "channelId": query.channel_id,
        "machine": machine,
    })))
}
