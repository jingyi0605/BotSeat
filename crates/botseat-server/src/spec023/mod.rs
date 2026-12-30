//! Spec 023 HTTP REST API handlers for Parallel Tasks (`/api/bots/{bot_id}/tasks*`)
//! and Temporary Sessions (`/api/bots/{bot_id}/side-chats*`).

use axum::Json;
use axum::Router;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use botseat_core::enums::{BotTaskDeliveryMode, ChannelKind};
use botseat_db::{
    CreateQuickTaskInput, CreateSideChatInput, Spec005BotRepo, Spec005ChatRepo, Spec023Repo,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::AuthContext;
use crate::computer_client::TurnCancelOutcome;
use crate::error::{ApiError, ApiResult};
use crate::spec005::bots::load_owned_bot;
use crate::state::AppState;
use crate::stop::{clear_run_cancel_pending, resolve_computer_target};

/// Capability token advertised by clients that understand `bot_tasks` and `bot_side_chat`.
pub const PARALLEL_TASKS_V1_CAPABILITY: &str = "parallelTasksV1";

/// Returns `true` when the caller advertised `parallelTasksV1` via `x-botseat-capabilities`
/// header or `?capabilities=...` query parameter.
pub fn client_supports_parallel_tasks(headers: &HeaderMap, query_caps: Option<&str>) -> bool {
    let contains_cap = |raw: &str| {
        raw.split([',', ' ', ';'])
            .map(str::trim)
            .any(|tok| tok.eq_ignore_ascii_case(PARALLEL_TASKS_V1_CAPABILITY))
    };
    if let Some(q) = query_caps
        && contains_cap(q)
    {
        return true;
    }
    ["x-botseat-capabilities", "x-botseat-client-capabilities"]
        .into_iter()
        .any(|header_name| {
            headers
                .get_all(header_name)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .any(contains_cap)
        })
}

/// Mount Spec 023 parallel-task and temporary-session routes onto the canonical `/api/*` router
/// (automatically accessible at `/api/v0/*` via `ApiV0NormalizeLayer`).
pub fn mount_spec023_routes(router: Router<AppState>) -> Router<AppState> {
    router
        .route(
            "/api/bots/{bot_id}/tasks",
            get(list_bot_tasks)
                .post(create_quick_task)
                .delete(clear_finished_bot_tasks),
        )
        .route(
            "/api/bots/{bot_id}/tasks/{task_id}",
            get(get_bot_task).delete(delete_bot_task),
        )
        .route(
            "/api/bots/{bot_id}/tasks/{task_id}/messages",
            post(post_bot_task_message),
        )
        .route(
            "/api/bots/{bot_id}/tasks/{task_id}/stop",
            post(stop_bot_task),
        )
        .route(
            "/api/bots/{bot_id}/tasks/{task_id}/view",
            post(view_bot_task),
        )
        .route(
            "/api/bots/{bot_id}/tasks/{task_id}/share",
            post(share_bot_task_result),
        )
        .route(
            "/api/bots/{bot_id}/side-chats",
            get(list_side_chats).post(create_side_chat),
        )
        .route(
            "/api/bots/{bot_id}/side-chats/{channel_id}",
            patch(patch_side_chat).delete(delete_side_chat),
        )
}

fn parse_delivery_mode(raw: Option<&str>, headers: &HeaderMap) -> BotTaskDeliveryMode {
    if let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty())
        && let Ok(parsed) = s.parse::<BotTaskDeliveryMode>()
    {
        return parsed;
    }
    if client_supports_parallel_tasks(headers, None) {
        BotTaskDeliveryMode::Panel
    } else {
        BotTaskDeliveryMode::Legacy
    }
}

/// Dispatch remote `turnCancel` and `stop_background_shells` for cancelled runs.
/// Returns `true` if any remote cancel transport call failed (caller should surface `202`
/// with `cancelTransportPending: true`).
async fn dispatch_remote_cancels(
    state: &AppState,
    bot_id: Uuid,
    active_remote_runs: &[(Uuid, Uuid)],
) -> bool {
    let mut transport_pending = false;
    for &(run_id, _sub_or_run_id) in active_remote_runs {
        state.plugins.purge_run_leases(bot_id, Some(run_id));
        let target_comp: Option<Uuid> =
            sqlx::query_scalar("SELECT target_computer_id FROM runs WHERE id = $1")
                .bind(run_id)
                .fetch_optional(&state.pool)
                .await
                .ok()
                .flatten();
        if let Some(target) = resolve_computer_target(state, target_comp, bot_id).await {
            match state
                .computer
                .cancel_turn_with_auth(
                    &target.base_url,
                    target.control_token.as_deref(),
                    target.control_epoch,
                    run_id,
                )
                .await
            {
                TurnCancelOutcome::TransportError(_) => {
                    transport_pending = true;
                }
                TurnCancelOutcome::Cancelled | TurnCancelOutcome::NotDispatched => {
                    let _ = clear_run_cancel_pending(&state.pool, run_id).await;
                }
            }
            let _ = state
                .computer
                .stop_background_shells_with_auth(
                    &target.base_url,
                    target.control_token.as_deref(),
                    target.control_epoch,
                    bot_id,
                    &[run_id],
                )
                .await;
        } else {
            let _ = clear_run_cancel_pending(&state.pool, run_id).await;
        }
    }
    transport_pending
}

// ----------------------------------------------------------------------------
// Parallel Tasks (`/api/bots/{bot_id}/tasks*`)
// ----------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListBotTasksQuery {
    pub include_completed: Option<bool>,
    pub limit: Option<i64>,
}

/// `GET /api/v0/bots/{bot_id}/tasks?includeCompleted=true&limit=20`
pub async fn list_bot_tasks(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
    Query(q): Query<ListBotTasksQuery>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let include_completed = q.include_completed.unwrap_or(true);
    let limit = q.limit.unwrap_or(20).clamp(1, 100);
    let repo = Spec023Repo::new(state.pool.clone());
    let tasks = repo
        .list_tasks_for_bot(
            bot.id,
            &bot.owner_user_id,
            bot.ownership_epoch,
            include_completed,
            limit,
        )
        .await?;
    Ok(Json(json!({ "tasks": tasks })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateQuickTaskRequest {
    pub prompt: String,
    pub client_id: String,
    pub origin_channel_id: Option<Uuid>,
    pub title: Option<String>,
    pub subagent_type: Option<String>,
    pub model: Option<String>,
    pub executor_profile: Option<String>,
    pub delivery_mode: Option<String>,
}

/// `POST /api/v0/bots/{bot_id}/tasks` — quick-dispatch a background task from the `+` button.
pub async fn create_quick_task(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<CreateQuickTaskRequest>,
) -> ApiResult<Response> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    if state.config.is_enterprise()
        && (req.model.as_deref().is_some_and(|s| !s.trim().is_empty())
            || req
                .executor_profile
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty()))
    {
        return Err(ApiError::forbidden(
            "enterprise_model_override_forbidden",
            "Enterprise bots always use the Hub-governed model and cannot override model or executorProfile",
        ));
    }

    let prompt = req.prompt.trim();
    let client_id = req.client_id.trim();
    if prompt.is_empty() || client_id.is_empty() {
        return Err(ApiError::bad_request(
            "invalid_request",
            "prompt and clientId are required",
        ));
    }

    let origin_channel_id = match req.origin_channel_id {
        Some(cid) => {
            let chat_repo = Spec005ChatRepo::new(state.pool.clone());
            let ch = chat_repo
                .verify_channel_access(cid, &auth.user_id, auth.actor_ownership_epoch)
                .await?;
            match ch.kind {
                ChannelKind::BotDm => {
                    let ch_bot = ch
                        .metadata
                        .get("botId")
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s).ok());
                    if ch_bot != Some(bot.id) {
                        return Err(ApiError::forbidden(
                            "origin_channel_mismatch",
                            "originChannelId does not belong to this bot",
                        ));
                    }
                }
                ChannelKind::BotSideChat => {
                    let sc_bot = ch
                        .metadata
                        .get("sideChat")
                        .and_then(|s| s.get("botId"))
                        .and_then(Value::as_str)
                        .and_then(|s| Uuid::parse_str(s).ok());
                    if sc_bot != Some(bot.id) {
                        return Err(ApiError::forbidden(
                            "origin_channel_mismatch",
                            "originChannelId does not belong to this bot",
                        ));
                    }
                }
                _ => {
                    return Err(ApiError::bad_request(
                        "invalid_origin_channel",
                        "Parallel tasks can only originate from a bot DM or temporary session",
                    ));
                }
            }
            cid
        }
        None => Spec005BotRepo::new(state.pool.clone())
            .find_primary_dm_channel(bot.id)
            .await?
            .ok_or_else(|| {
                ApiError::not_found("channel_not_found", "Primary DM channel not found for bot")
            })?,
    };

    let delivery_mode = parse_delivery_mode(req.delivery_mode.as_deref(), &headers);
    let repo = Spec023Repo::new(state.pool.clone());
    let (task, subagent, was_duplicate) = repo
        .create_quick_task(&CreateQuickTaskInput {
            bot_id: bot.id,
            owner_user_id: bot.owner_user_id.clone(),
            ownership_epoch: bot.ownership_epoch,
            origin_channel_id,
            client_id: client_id.to_owned(),
            title: req.title,
            prompt: prompt.to_owned(),
            delivery_mode,
            raw_subagent_type: req.subagent_type,
            model: if state.config.is_enterprise() {
                None
            } else {
                req.model
            },
            executor_profile: if state.config.is_enterprise() {
                None
            } else {
                req.executor_profile
            },
            inference_provider: None,
            inference_reasoning: None,
        })
        .await?;

    let detail = repo
        .get_task_detail(bot.id, task.id, &bot.owner_user_id, bot.ownership_epoch)
        .await?;

    if !was_duplicate {
        state.wakeup.notify();
    }

    let status = if was_duplicate {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((
        status,
        Json(json!({
            "task": detail.map(|d| serde_json::to_value(d.task).unwrap_or(Value::Null)).unwrap_or_else(|| serde_json::to_value(&task).unwrap_or(Value::Null)),
            "taskId": task.id,
            "subagentId": subagent.id,
            "duplicate": was_duplicate,
        })),
    )
        .into_response())
}

/// `GET /api/v0/bots/{bot_id}/tasks/{task_id}`
pub async fn get_bot_task(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, task_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec023Repo::new(state.pool.clone());
    let detail = repo
        .get_task_detail(bot.id, task_id, &bot.owner_user_id, bot.ownership_epoch)
        .await?
        .ok_or_else(|| ApiError::not_found("task_not_found", "Task not found"))?;
    Ok(Json(json!({ "task": detail })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostBotTaskMessageRequest {
    pub content: String,
    pub client_id: String,
    pub generation: Option<i64>,
}

/// `POST /api/v0/bots/{bot_id}/tasks/{task_id}/messages` — targeted steering or resume.
pub async fn post_bot_task_message(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, task_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<PostBotTaskMessageRequest>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec023Repo::new(state.pool.clone());
    let outcome = repo
        .steer_or_resume_task(
            bot.id,
            task_id,
            &bot.owner_user_id,
            bot.ownership_epoch,
            req.generation,
            &req.client_id,
            &req.content,
        )
        .await?;
    let detail = repo
        .get_task_detail(bot.id, task_id, &bot.owner_user_id, bot.ownership_epoch)
        .await?;
    if !outcome.was_duplicate {
        state.wakeup.notify();
    }
    Ok(Json(json!({
        "task": detail.map(|d| serde_json::to_value(d).unwrap_or(Value::Null)).unwrap_or_else(|| serde_json::to_value(&outcome.task).unwrap_or(Value::Null)),
        "message": outcome.message,
        "delivery": outcome.delivery,
        "duplicate": outcome.was_duplicate,
    })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopBotTaskRequest {
    pub generation: Option<i64>,
}

/// `POST /api/v0/bots/{bot_id}/tasks/{task_id}/stop` — targeted stop of one task and its descendants.
pub async fn stop_bot_task(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, task_id)): Path<(Uuid, Uuid)>,
    body: Option<Json<StopBotTaskRequest>>,
) -> ApiResult<Response> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let expected_generation = body.and_then(|Json(b)| b.generation);
    let repo = Spec023Repo::new(state.pool.clone());
    let outcome = repo
        .cancel_task(
            bot.id,
            task_id,
            &bot.owner_user_id,
            bot.ownership_epoch,
            expected_generation,
            "stopped_by_user",
        )
        .await?
        .ok_or_else(|| ApiError::not_found("task_not_found", "Task not found"))?;
    let transport_pending =
        dispatch_remote_cancels(&state, bot.id, &outcome.active_remote_runs).await;
    let detail = repo
        .get_task_detail(bot.id, task_id, &bot.owner_user_id, bot.ownership_epoch)
        .await?;
    state.wakeup.notify();

    let status = if transport_pending {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(json!({
            "task": detail.map(|d| serde_json::to_value(d).unwrap_or(Value::Null)).unwrap_or_else(|| serde_json::to_value(&outcome.task).unwrap_or(Value::Null)),
            "cancelledSubagentIds": outcome.cancelled_subagent_ids,
            "cancelledRunIds": outcome.cancelled_run_ids,
            "cancelledApprovalIds": outcome.cancelled_approval_ids,
            "cancelTransportPending": transport_pending,
        })),
    )
        .into_response())
}

/// `DELETE /api/v0/bots/{bot_id}/tasks/{task_id}` — permanently delete a single parallel task record.
/// If the task is still active, safely cancels its subagents, approvals, leases and remote runs first.
pub async fn delete_bot_task(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, task_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec023Repo::new(state.pool.clone());
    if let Some(detail) = repo
        .get_task_detail(bot.id, task_id, &bot.owner_user_id, bot.ownership_epoch)
        .await?
        && matches!(
            detail.task.status,
            botseat_core::enums::BotTaskStatus::Queued
                | botseat_core::enums::BotTaskStatus::Running
                | botseat_core::enums::BotTaskStatus::WaitingApproval
        )
        && let Some(outcome) = repo
            .cancel_task(
                bot.id,
                task_id,
                &bot.owner_user_id,
                bot.ownership_epoch,
                None,
                "deleted_by_user",
            )
            .await?
    {
        let _ = dispatch_remote_cancels(&state, bot.id, &outcome.active_remote_runs).await;
        state.wakeup.notify();
    }
    let deleted = repo
        .delete_task(bot.id, task_id, &bot.owner_user_id, bot.ownership_epoch)
        .await?;
    if !deleted {
        return Err(ApiError::not_found("task_not_found", "Task not found"));
    }
    Ok(Json(json!({
        "deleted": true,
        "taskId": task_id,
    })))
}

/// `DELETE /api/v0/bots/{bot_id}/tasks` — permanently delete all finished parallel task records.
pub async fn clear_finished_bot_tasks(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec023Repo::new(state.pool.clone());
    let deleted_ids = repo
        .clear_finished_tasks(bot.id, &bot.owner_user_id, bot.ownership_epoch)
        .await?;
    Ok(Json(json!({
        "deletedIds": deleted_ids,
        "deletedCount": deleted_ids.len(),
    })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewBotTaskRequest {
    pub generation: Option<i64>,
}

/// `POST /api/v0/bots/{bot_id}/tasks/{task_id}/view` — mark a task's current result generation as viewed.
pub async fn view_bot_task(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, task_id)): Path<(Uuid, Uuid)>,
    body: Option<Json<ViewBotTaskRequest>>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let gen_opt = body.and_then(|Json(b)| b.generation);
    let repo = Spec023Repo::new(state.pool.clone());
    let updated = repo
        .mark_task_viewed(
            bot.id,
            task_id,
            &bot.owner_user_id,
            bot.ownership_epoch,
            gen_opt,
        )
        .await?
        .ok_or_else(|| ApiError::not_found("task_not_found", "Task not found"))?;
    let detail = repo
        .get_task_detail(bot.id, updated.id, &bot.owner_user_id, bot.ownership_epoch)
        .await?;
    state.wakeup.notify();
    Ok(Json(json!({
        "task": detail.map(|d| serde_json::to_value(d).unwrap_or(Value::Null)).unwrap_or_else(|| serde_json::to_value(&updated).unwrap_or(Value::Null)),
    })))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareBotTaskRequest {
    pub generation: Option<i64>,
}

/// `POST /api/v0/bots/{bot_id}/tasks/{task_id}/share` — idempotently bring a completed task result
/// back into its originating conversation without waking the bot.
pub async fn share_bot_task_result(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, task_id)): Path<(Uuid, Uuid)>,
    body: Option<Json<ShareBotTaskRequest>>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let expected_generation = body.and_then(|Json(b)| b.generation);
    let repo = Spec023Repo::new(state.pool.clone());
    let (message, was_duplicate) = repo
        .share_task_result_to_channel(
            bot.id,
            task_id,
            &bot.owner_user_id,
            bot.ownership_epoch,
            expected_generation,
        )
        .await?;
    if !was_duplicate {
        state.wakeup.notify();
    }
    Ok(Json(json!({
        "message": message,
        "duplicate": was_duplicate,
    })))
}

// ----------------------------------------------------------------------------
// Temporary Sessions (`/api/bots/{bot_id}/side-chats*`)
// ----------------------------------------------------------------------------

/// `GET /api/v0/bots/{bot_id}/side-chats`
pub async fn list_side_chats(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path(bot_id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec023Repo::new(state.pool.clone());
    let side_chats = repo
        .list_side_chats_for_bot(bot.id, &bot.owner_user_id, bot.ownership_epoch)
        .await?;
    Ok(Json(json!({ "sideChats": side_chats })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSideChatRequest {
    pub client_id: String,
    pub name: Option<String>,
    pub initial_message: Option<String>,
    pub delivery_mode: Option<String>,
}

/// `POST /api/v0/bots/{bot_id}/side-chats` -> `201 Created` (or `200 OK` on clientId retry).
pub async fn create_side_chat(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    headers: HeaderMap,
    Path(bot_id): Path<Uuid>,
    Json(req): Json<CreateSideChatRequest>,
) -> ApiResult<Response> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let delivery_mode = parse_delivery_mode(req.delivery_mode.as_deref(), &headers);
    let repo = Spec023Repo::new(state.pool.clone());
    let outcome = repo
        .create_side_chat(&CreateSideChatInput {
            bot_id: bot.id,
            owner_user_id: bot.owner_user_id.clone(),
            ownership_epoch: bot.ownership_epoch,
            client_id: req.client_id,
            name: req.name,
            initial_message: req.initial_message,
            delivery_mode,
        })
        .await?;
    if !outcome.was_duplicate {
        state.wakeup.notify();
    }
    let status = if outcome.was_duplicate {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((
        status,
        Json(json!({
            "sideChat": outcome.side_chat,
            "channel": outcome.channel,
            "initialMessage": outcome.initial_message,
            "duplicate": outcome.was_duplicate,
        })),
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchSideChatRequest {
    pub name: Option<String>,
    pub is_open: Option<bool>,
}

/// `PATCH /api/v0/bots/{bot_id}/side-chats/{channel_id}` — rename, close (`isOpen=false`), or reopen (`isOpen=true`).
pub async fn patch_side_chat(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, channel_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<PatchSideChatRequest>,
) -> ApiResult<Json<Value>> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec023Repo::new(state.pool.clone());
    let updated = repo
        .update_side_chat(
            bot.id,
            channel_id,
            &bot.owner_user_id,
            bot.ownership_epoch,
            req.name.as_deref(),
            req.is_open,
        )
        .await?
        .ok_or_else(|| ApiError::not_found("side_chat_not_found", "Temporary session not found"))?;
    state.wakeup.notify();
    Ok(Json(json!({ "sideChat": updated })))
}

/// `DELETE /api/v0/bots/{bot_id}/side-chats/{channel_id}` — two-phase FK-safe deletion preserving
/// `memory_facts` and primary `bot_dm`.
pub async fn delete_side_chat(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthContext>,
    Path((bot_id, channel_id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Response> {
    let bot = load_owned_bot(&state, &auth, bot_id).await?;
    let repo = Spec023Repo::new(state.pool.clone());
    let begin = repo
        .begin_delete_side_chat(bot.id, channel_id, &bot.owner_user_id, bot.ownership_epoch)
        .await?;
    if begin.already_deleted {
        return Ok((
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "deleted": true,
                "channelId": channel_id,
                "cancelTransportPending": false,
            })),
        )
            .into_response());
    }

    let transport_pending =
        dispatch_remote_cancels(&state, bot.id, &begin.active_remote_runs).await;
    state.wakeup.notify();

    if transport_pending {
        return Ok((
            StatusCode::ACCEPTED,
            Json(json!({
                "ok": true,
                "deleted": false,
                "deleting": true,
                "channelId": channel_id,
                "cancelTransportPending": true,
            })),
        )
            .into_response());
    }

    let _ = repo.finalize_delete_side_chat(bot.id, channel_id).await?;
    state.wakeup.notify();
    Ok((
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "deleted": true,
            "channelId": channel_id,
            "cancelTransportPending": false,
        })),
    )
        .into_response())
}
